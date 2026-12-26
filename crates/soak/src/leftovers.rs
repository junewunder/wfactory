use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::unit::State;
use os::{End, How, JobName, Observed, Os};

use crate::breach::Breach;
use crate::rig::Unit;

const PROC: &str = "/proc";
const NO_SUCH_PROCESS: i32 = 3;
const STARTED_AFTER_THE_NAME: usize = 19;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Process,
    Service,
    UnitFile,
    GitLock,
    WorkTree,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Process => "process",
            Kind::Service => "service",
            Kind::UnitFile => "unit file",
            Kind::GitLock => "git lock",
            Kind::WorkTree => "work tree of a done unit",
        })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Leftovers(BTreeSet<(Kind, String)>);

impl Leftovers {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn breaches(&self) -> impl Iterator<Item = Breach> {
        self.0.iter().map(|(kind, what)| Breach {
            title: "A run that was stopped left something behind",
            said: format!("{kind}: {what}"),
            unit: None,
            at: None,
        })
    }
}

impl fmt::Display for Leftovers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return writeln!(f, "nothing left behind");
        }
        writeln!(f, "{} left behind:", self.0.len())?;
        for (kind, what) in &self.0 {
            writeln!(f, "  {kind}: {what}")?;
        }
        Ok(())
    }
}

pub struct World<'a> {
    pub root: &'a Path,
    pub git_dir: &'a Path,
    pub state_dir: &'a Path,
    pub service_dir: &'a Path,
    pub jobs: &'a str,
    pub keeper: &'a JobName,
    pub began: StartedAt,
}

impl World<'_> {
    pub fn left(&self, units: &[Unit], os: &dyn Os) -> anyhow::Result<Leftovers> {
        let shown = |paths: Vec<PathBuf>| paths.into_iter().map(|path| path.display().to_string());
        let mut left = BTreeSet::new();
        let mut add = |kind, found: &mut dyn Iterator<Item = String>| {
            left.extend(found.map(|what| (kind, what)));
        };
        add(Kind::Process, &mut self.processes()?.into_iter());
        add(Kind::Service, &mut self.services(os)?.into_iter());
        add(Kind::UnitFile, &mut shown(self.unit_files()?));
        add(Kind::GitLock, &mut shown(self.git_locks()?));
        add(Kind::WorkTree, &mut shown(self.done_work_trees(units)?));
        Ok(Leftovers(left))
    }

    fn processes(&self) -> anyhow::Result<Vec<String>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(PROC).with_context(|| format!("cannot read {PROC}"))? {
            let name = entry?.file_name();
            let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let Some(command) = of_process(pid, "cmdline")? else {
                continue;
            };
            if names_dir(&command, self.root)
                && StartedAt::of(pid)?.is_some_and(|started| started > self.began)
            {
                let command = String::from_utf8_lossy(&command).replace('\0', " ");
                let command: Vec<&str> = command.split_whitespace().collect();
                found.push(format!("{pid}: {}", command.join(" ")));
            }
        }
        Ok(found)
    }

    fn services(&self, os: &dyn Os) -> anyhow::Result<Vec<String>> {
        let mut services = os.names(self.jobs)?;
        if holds_on(&os.observe(self.keeper)) {
            services.push(self.keeper.clone());
        }
        Ok(services.iter().map(JobName::systemd_unit).collect())
    }

    fn unit_files(&self) -> anyhow::Result<Vec<PathBuf>> {
        let keeper = self.keeper.systemd_unit();
        files_under(self.service_dir, &|name| {
            name != keeper && (name.contains(self.jobs) || name.contains(self.keeper.as_str()))
        })
    }

    fn git_locks(&self) -> anyhow::Result<Vec<PathBuf>> {
        files_under(self.git_dir, &|name| name.ends_with(".lock"))
    }

    fn done_work_trees(&self, units: &[Unit]) -> anyhow::Result<Vec<PathBuf>> {
        let is_done = |id| {
            units
                .iter()
                .any(|unit| unit.id == id && unit.state == State::Done)
        };
        let mut found = Vec::new();
        for dir in [lane::WORK_DIR, lane::LANDING_DIR, lane::BASE_DIR] {
            for entry in entries(&self.state_dir.join(dir))? {
                let name = entry.file_name();
                let unit = name.to_str().and_then(lane::work_tree_of);
                if unit.is_some_and(|(unit, _)| is_done(unit)) {
                    found.push(entry.path());
                }
            }
        }
        Ok(found)
    }
}

fn holds_on(keeper: &Observed) -> bool {
    !matches!(
        keeper,
        Observed::Absent
            | Observed::NotStarted
            | Observed::Ended(End {
                how: How::Exited { code: 0 },
                ..
            })
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StartedAt(u64);

impl StartedAt {
    pub fn of_this_process() -> anyhow::Result<StartedAt> {
        StartedAt::of(std::process::id())?.context("this process is not in /proc")
    }

    fn of(pid: u32) -> anyhow::Result<Option<StartedAt>> {
        let Some(stat) = of_process(pid, "stat")? else {
            return Ok(None);
        };
        let stat = String::from_utf8_lossy(&stat);
        stat.rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(STARTED_AFTER_THE_NAME))
            .and_then(|ticks| ticks.parse().ok())
            .map(|ticks| Some(StartedAt(ticks)))
            .with_context(|| format!("{PROC}/{pid}/stat gives no start time: {stat}"))
    }
}

fn of_process(pid: u32, file: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let path = Path::new(PROC).join(pid.to_string()).join(file);
    match std::fs::read(&path) {
        Ok(read) => Ok(Some(read)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) || error.raw_os_error() == Some(NO_SUCH_PROCESS) =>
        {
            Ok(None)
        }
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn names_dir(command: &[u8], dir: &Path) -> bool {
    let dir = dir.as_os_str().as_encoded_bytes();
    let in_a_name =
        |byte: &u8| byte.is_ascii_alphanumeric() || !byte.is_ascii() || b"._-".contains(byte);
    command.windows(dir.len()).enumerate().any(|(at, window)| {
        window == dir
            && !command.get(at + dir.len()).is_some_and(in_a_name)
            && !at
                .checked_sub(1)
                .and_then(|before| command.get(before))
                .is_some_and(in_a_name)
    })
}

fn files_under(dir: &Path, wanted: &dyn Fn(&str) -> bool) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut unread = vec![dir.to_path_buf()];
    while let Some(dir) = unread.pop() {
        for entry in entries(&dir)? {
            if entry.file_type()?.is_dir() {
                unread.push(entry.path());
            } else if entry.file_name().to_str().is_some_and(wanted) {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

fn entries(dir: &Path) -> anyhow::Result<Vec<std::fs::DirEntry>> {
    let read = std::fs::read_dir(dir).and_then(Iterator::collect);
    match read {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read.with_context(|| format!("cannot read {}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use test_services::Scripted;
    use tracker::UnitId;

    use super::*;

    const JOBS: &str = "wf-0a1b2c3d-";
    const BEFORE_ALL: StartedAt = StartedAt(0);

    struct Temporary {
        dir: tempfile::TempDir,
        keeper: JobName,
        os: Scripted,
    }

    struct Sleeping(Child);

    impl Drop for Sleeping {
        fn drop(&mut self) {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }

    impl Temporary {
        fn new() -> Temporary {
            let world = Temporary {
                dir: tempfile::tempdir().unwrap(),
                keeper: JobName::new("wf-keeper-0a1b2c3d").unwrap(),
                os: Scripted::new(),
            };
            world.os.set(&world.keeper, Observed::NotStarted);
            world
        }

        fn plant(&self, file: &str) -> String {
            let path = self.dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path.display().to_string()
        }

        fn sleeper(&self) -> Sleeping {
            let followed = self.plant("followed");
            let child = Command::new("tail")
                .args(["-f", &followed])
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Sleeping(child)
        }

        fn left_since(&self, began: StartedAt) -> Leftovers {
            let root = self.dir.path();
            let world = World {
                root,
                git_dir: &root.join("repo/.git"),
                state_dir: &root.join("repo/.wf"),
                service_dir: &root.join("services"),
                jobs: JOBS,
                keeper: &self.keeper,
                began,
            };
            let units =
                [(1, State::Done), (2, State::Queued), (3, State::Dropped)].map(|(id, state)| {
                    Unit {
                        id: UnitId(id),
                        state,
                    }
                });
            world.left(&units, &self.os).unwrap()
        }

        fn left(&self) -> Leftovers {
            self.left_since(BEFORE_ALL)
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn one_of_each_kind_is_listed_once_under_its_kind() {
        let world = Temporary::new();
        let sleeper = world.sleeper();
        let job = JobName::new(format!("{JOBS}4")).unwrap();
        world.os.set(&job, Observed::NotStarted);
        let unit_file = world.plant(&format!("services/{JOBS}5.service"));
        let lock = world.plant("repo/.git/index.lock");
        world.plant("repo/.wf/work/unit-1-a2/Cargo.lock");
        let root = world.dir.path().display();
        let left = world.left();
        assert_eq!(
            left.to_string(),
            format!(
                "5 left behind:\n  \
                 process: {}: tail -f {root}/followed\n  \
                 service: {JOBS}4.service\n  \
                 unit file: {unit_file}\n  \
                 git lock: {lock}\n  \
                 work tree of a done unit: {root}/repo/.wf/work/unit-1-a2\n",
                sleeper.0.id()
            )
        );
        assert!(!left.is_empty());
        assert_eq!(
            left.breaches().map(|breach| breach.said).nth(3).unwrap(),
            format!("git lock: {lock}")
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn a_work_tree_is_left_behind_only_once_its_unit_is_done() {
        let world = Temporary::new();
        world.plant("repo/.wf/work/unit-2-a1/kept");
        world.plant("repo/.wf/work/unit-3-a1/kept");
        world.plant("repo/.wf/work/notes/kept");
        assert_eq!(world.left().to_string(), "nothing left behind\n");
        for dir in ["landing", "base"] {
            world.plant(&format!("repo/.wf/{dir}/unit-1-a1/kept"));
        }
        assert_eq!(world.left().0.len(), 2);
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn a_lock_in_the_git_directory_of_a_work_tree_is_found() {
        let world = Temporary::new();
        let lock = world.plant("repo/.git/worktrees/unit-2-a1/index.lock");
        assert_eq!(
            world.left(),
            Leftovers([(Kind::GitLock, lock)].into_iter().collect())
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn the_keepers_unit_file_stays_for_the_next_login_but_a_half_written_one_is_left_behind() {
        let world = Temporary::new();
        let keeper = world.keeper.systemd_unit();
        world.plant(&format!("services/{keeper}"));
        world.plant(&format!("services/default.target.wants/{keeper}"));
        world.plant("services/wf-keeper-99999999.service");
        assert!(world.left().is_empty());
        let partial = world.plant(&format!("services/.{keeper}.partial"));
        assert_eq!(
            world.left(),
            Leftovers([(Kind::UnitFile, partial)].into_iter().collect())
        );
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn a_keeper_that_runs_on_or_failed_is_left_behind_and_one_that_ended_well_is_not() {
        let world = Temporary::new();
        let ended = |code| {
            Observed::Ended(End {
                how: How::Exited { code },
                ended_at: None,
                memory_peak: None,
                cpu_ns: None,
                timed_out: false,
                asleep: None,
            })
        };
        for (observed, left) in [
            (Observed::Absent, 0),
            (ended(0), 0),
            (ended(1), 1),
            (Observed::Starting, 1),
        ] {
            world.os.set(&world.keeper, observed.clone());
            assert_eq!(world.left().0.len(), left, "{observed:?}");
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "looks in /proc for what a run left"
    )]
    fn a_process_older_than_the_run_was_not_left_by_it() {
        let world = Temporary::new();
        let sleeper = world.sleeper();
        let started = StartedAt::of(sleeper.0.id()).unwrap().unwrap();
        assert!(world.left_since(started).is_empty());
        assert_eq!(world.left_since(StartedAt(started.0 - 1)).0.len(), 1);
    }

    #[test]
    fn a_directory_is_named_only_as_a_whole_path() {
        let dir = Path::new("/tmp/run");
        for named in ["ls\0/tmp/run\0", "--dir=/tmp/run/repo", "cd '/tmp/run'"] {
            assert!(names_dir(named.as_bytes(), dir), "{named}");
        }
        for other in [
            "/tmp/run2",
            "/tmp/run-b/x",
            "/private/tmp/run",
            "/tmp/ru",
            "",
        ] {
            assert!(!names_dir(other.as_bytes(), dir), "{other}");
        }
    }
}
