use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};
use test_services::Counter;

use super::silence::{Questions, Silence};

const CGROUPS: &str = "/sys/fs/cgroup";
const OWN_CGROUP: &str = "/proc/self/cgroup";
const PATH: &str = "PATH";
const COUNTER: &str = "counter";
const RUNTIME_DIR: &str = "XDG_RUNTIME_DIR";
const SESSION_BUS: &str = "DBUS_SESSION_BUS_ADDRESS";
const UNITS: &str = "systemd/user";
const NEEDED_TARGETS: [&str; 3] = ["basic.target", "default.target", "shutdown.target"];
const A_TARGET: &str = "[Unit]\nDefaultDependencies=no\n";
const HELD: &str = "held";
const GROUP: &str = "group";
const CLEANS_UP: &str = "cleans-up";
const ITS_OWN_SCOPE: &str = "init.scope";
const LOOKS_FOR_IT: usize = 3000;
const BETWEEN_LOOKS: Duration = Duration::from_millis(10);

const LIVES_WHILE_HELD: &str = "cat /proc/self/cgroup > \"$0/group\" && { /usr/lib/systemd/systemd --user --unit=basic.target & exec flock \"$0/held\" true; }";
const JOINS: &str = "echo $$ > \"$0\" && exec \"$@\"";
const LEAVES_NOTHING: &str = "{
  echo 1 > \"$1/cgroup.kill\"
  for _ in $(seq 100); do
    find \"$1\" -depth -type d -exec rmdir {} \\;
    [ -d \"$1\" ] || break
    sleep 0.1
  done
  chmod -R u+rwx \"$2\"
  rm -rf \"$2\"
  exit 0
} 2>/dev/null
";

const PROPERTIES: [&str; 7] = [
    "Type=exec",
    "Delegate=yes",
    "KillSignal=SIGKILL",
    "OOMPolicy=continue",
    "TasksMax=infinity",
    "StandardOutput=null",
    "StandardError=null",
];

static STARTED: AtomicUsize = AtomicUsize::new(0);

pub struct Managers {
    idle: Mutex<Vec<Manager>>,
    why_none: Option<String>,
    questions: Option<Questions>,
}

impl Managers {
    pub fn here() -> Managers {
        let managers = match Manager::started() {
            Ok(first) => Managers {
                idle: Mutex::new(vec![first]),
                why_none: None,
                questions: None,
            },
            Err(error) => Managers::none(format!("{error:#}")),
        };
        managers.asked(Questions::default())
    }

    pub fn none(why: String) -> Managers {
        Managers {
            idle: Mutex::default(),
            why_none: Some(why),
            questions: None,
        }
    }

    pub fn asked(self, questions: Questions) -> Managers {
        Managers {
            questions: Some(questions),
            ..self
        }
    }

    pub fn silences_during<T>(
        &self,
        manager: Option<&Manager>,
        work: impl FnOnce() -> T,
    ) -> (T, Vec<Silence>) {
        let Some(questions) = &self.questions else {
            return (work(), Vec::new());
        };
        let runtime = manager.map(|manager| manager.runtime.as_path());
        questions.asked_during(
            |question| {
                if let Some(runtime) = runtime {
                    reach_the_manager_in(runtime, question);
                }
            },
            work,
        )
    }

    pub fn count_jobs(&self) -> bool {
        self.why_none.is_none()
    }

    pub fn told(&self) -> String {
        self.why_none.as_ref().map_or_else(String::new, |why| {
            format!(
                "the jobs that tests start through systemd are not counted below, neither their processor time nor how many services they are: no user manager could be started for them: {why}\n"
            )
        })
    }

    pub fn take(&self) -> anyhow::Result<Option<Manager>> {
        if self.why_none.is_some() {
            return Ok(None);
        }
        let idle = self.idle.lock().ok().and_then(|mut idle| idle.pop());
        match idle {
            Some(manager) => Ok(Some(manager)),
            None => Manager::started().or_else(|_| Manager::started()).map(Some),
        }
    }

    pub fn give_back(&self, manager: Manager) {
        if manager.is_as_it_started()
            && let Ok(mut idle) = self.idle.lock()
        {
            idle.push(manager);
        }
    }
}

pub struct Manager {
    runtime: PathBuf,
    group: PathBuf,
    programs: PathBuf,
    counter: Counter,
    _held: File,
}

impl Manager {
    fn started() -> anyhow::Result<Manager> {
        let outer =
            std::env::var_os(RUNTIME_DIR).with_context(|| format!("{RUNTIME_DIR} is not set"))?;
        let own = cgroup_named_in(Path::new(OWN_CGROUP))?;
        let name = format!(
            "wf-test-jobs-{}-{}",
            std::process::id(),
            STARTED.fetch_add(1, Ordering::Relaxed)
        );
        let runtime = Path::new(&outer).join(&name);
        let programs = own.join(&name);
        let started = Manager::started_in(&name, &runtime, &programs);
        if started.is_err() {
            let _ = std::fs::remove_dir(&programs);
            let _ = std::fs::remove_dir_all(&runtime);
        }
        started
    }

    fn started_in(name: &str, runtime: &Path, programs: &Path) -> anyhow::Result<Manager> {
        std::fs::create_dir(programs)
            .with_context(|| format!("cannot make {}", programs.display()))?;
        DirBuilder::new()
            .mode(0o700)
            .create(runtime)
            .with_context(|| format!("cannot make {}", runtime.display()))?;
        let units = runtime.join(UNITS);
        std::fs::create_dir_all(&units)?;
        for target in NEEDED_TARGETS {
            std::fs::write(units.join(target), A_TARGET)?;
        }
        std::fs::write(runtime.join(CLEANS_UP), LEAVES_NOTHING)?;
        let path = std::env::var_os(PATH).unwrap_or_default();
        let counter = Counter::in_folder(&runtime.join(COUNTER), &path)
            .context("cannot count the services that tests start")?;
        let held = File::create(runtime.join(HELD))?;
        held.lock()?;
        start_service(name, runtime, programs)?;
        let ready = runtime.join("systemd/private");
        for _ in 0..LOOKS_FOR_IT {
            if ready.exists() {
                count_what_jobs_start(runtime, &counter)?;
                return Ok(Manager {
                    group: cgroup_named_in(&runtime.join(GROUP))?,
                    runtime: runtime.to_path_buf(),
                    programs: programs.to_path_buf(),
                    counter,
                    _held: held,
                });
            }
            std::thread::sleep(BETWEEN_LOOKS);
        }
        bail!("the user manager started as {name} did not answer")
    }

    pub fn holding(&self, command: &Command) -> anyhow::Result<Command> {
        let mut held = Command::new("sh");
        held.args(["-c", JOINS])
            .arg(self.programs.join("cgroup.procs"))
            .arg(command.get_program())
            .args(command.get_args());
        if let Some(dir) = command.get_current_dir() {
            held.current_dir(dir);
        }
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => held.env(name, value),
                None => held.env_remove(name),
            };
        }
        let path = command
            .get_envs()
            .find(|(name, _)| *name == PATH)
            .map_or_else(
                || std::env::var_os(PATH),
                |(_, path)| path.map(OsString::from),
            );
        held.env(PATH, self.counter.first_on(&path.unwrap_or_default())?);
        reach_the_manager_in(&self.runtime, &mut held);
        Ok(held)
    }

    pub fn services_started(&self) -> anyhow::Result<usize> {
        self.counter
            .services_started()
            .context("cannot read how many services were started")
    }

    pub fn used(&self) -> anyhow::Result<Duration> {
        Ok(used_by(&self.programs)? + used_by(&self.group)?)
    }

    pub fn end_what_is_left(&self) {
        let _ = std::fs::write(self.programs.join("cgroup.kill"), "1");
    }

    fn is_as_it_started(&self) -> bool {
        let started_no_unit = folders_in(&self.group).is_ok_and(|found| found == [ITS_OWN_SCOPE]);
        let installed_none = std::fs::read_dir(self.runtime.join(UNITS))
            .is_ok_and(|units| units.count() == NEEDED_TARGETS.len());
        started_no_unit && installed_none
    }
}

fn reach_the_manager_in(runtime: &Path, command: &mut Command) {
    command.env(RUNTIME_DIR, runtime).env_remove(SESSION_BUS);
}

fn count_what_jobs_start(runtime: &Path, counter: &Counter) -> anyhow::Result<()> {
    let ask = |args: &[&OsStr]| -> anyhow::Result<String> {
        let mut command = Command::new("systemctl");
        command.arg("--user").args(args).stdin(Stdio::null());
        reach_the_manager_in(runtime, &mut command);
        let asked = command.output().context("cannot run systemctl")?;
        if !asked.status.success() {
            bail!(
                "systemctl {args:?}: {}",
                String::from_utf8_lossy(&asked.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&asked.stdout).into_owned())
    };
    let environment = ask(&["show-environment".as_ref()])?;
    let path = environment
        .lines()
        .find_map(|line| line.strip_prefix(PATH)?.strip_prefix('='))
        .context("the user manager gives its jobs no PATH")?;
    let mut counted = OsString::from(format!("{PATH}="));
    counted.push(counter.first_on(path.as_ref())?);
    ask(&["set-environment".as_ref(), &counted]).map(drop)
}

fn start_service(name: &str, runtime: &Path, programs: &Path) -> anyhow::Result<()> {
    let [folder, joined] = [runtime, programs].map(|path| path.display().to_string());
    let units = format!("{folder}/systemd/transient:{folder}/{UNITS}");
    let mut command = Command::new("systemd-run");
    command
        .args(["--user", "--quiet", "--collect", "--expand-environment=no"])
        .args(["--unit", name]);
    for property in PROPERTIES {
        command.args(["-p", property]);
    }
    let asked = command
        .arg("-p")
        .arg(format!("UnsetEnvironment={SESSION_BUS}"))
        .arg("-p")
        .arg(format!(
            "ExecStopPost=/bin/sh \"{folder}/{CLEANS_UP}\" \"{joined}\" \"{folder}\""
        ))
        .arg(format!("--setenv={RUNTIME_DIR}={folder}"))
        .arg(format!("--setenv=SYSTEMD_UNIT_PATH={units}"))
        .args(["--", "/bin/sh", "-c", LIVES_WHILE_HELD])
        .arg(runtime)
        .stdin(Stdio::null())
        .output()
        .context("cannot run systemd-run")?;
    if !asked.status.success() {
        bail!(
            "systemd-run: {}",
            String::from_utf8_lossy(&asked.stderr).trim()
        );
    }
    Ok(())
}

fn cgroup_named_in(file: &Path) -> anyhow::Result<PathBuf> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
        .with_context(|| format!("{} names no control group of version 2", file.display()))?;
    Ok(Path::new(CGROUPS).join(path))
}

fn used_by(group: &Path) -> anyhow::Result<Duration> {
    let file = group.join("cpu.stat");
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("cannot read {}", file.display()))?;
    let micros = text
        .lines()
        .find_map(|line| line.strip_prefix("usage_usec "))
        .with_context(|| format!("{} holds no usage_usec", file.display()))?;
    Ok(Duration::from_micros(micros.parse()?))
}

fn folders_in(group: &Path) -> std::io::Result<Vec<OsString>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(group)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.file_name());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};

    use super::*;

    const HOLDS_ONE: &str = "test_run::managers::tests::holds_a_manager_until_it_is_killed";
    const ENDS: &str = "SAID:";

    fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..LOOKS_FOR_IT {
            if done() {
                return;
            }
            std::thread::sleep(BETWEEN_LOOKS);
        }
        panic!("never {what}");
    }

    fn sh(manager: &Manager, script: &str) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        assert!(
            manager
                .holding(&command)
                .unwrap()
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "starts a systemd user manager")]
    fn a_manager_in_which_a_job_ran_or_a_service_was_installed_is_not_used_again() {
        let managers = Managers::here();
        assert_eq!(managers.told(), "");
        let idle = || managers.idle.lock().unwrap().len();
        for (script, again) in [
            ("true", 1),
            ("systemd-run --user --quiet -p RemainAfterExit=yes true", 0),
            ("touch \"$XDG_RUNTIME_DIR/systemd/user/a.service\"", 0),
        ] {
            let manager = managers.take().unwrap().unwrap();
            sh(&manager, script);
            managers.give_back(manager);
            assert_eq!(idle(), again, "{script}");
        }
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "starts a systemd user manager")]
    fn a_manager_knows_no_unit_of_the_person_and_no_bus_of_their_session() {
        let manager = Manager::started().unwrap();
        sh(
            &manager,
            "[ -z \"${DBUS_SESSION_BUS_ADDRESS+set}\" ] && [ -z \"$(systemctl --user list-unit-files --no-legend | grep -v -e '^basic.target' -e '^default.target' -e '^shutdown.target' -e '\\.mount ' -e '\\.slice ' -e '\\.scope ')\" ]",
        );
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "starts a systemd user manager")]
    fn the_manager_a_test_program_was_given_is_the_one_asked_for_an_answer() {
        let managers = Managers::here().asked(Questions {
            answers_within: Duration::from_secs(1),
            ..Questions::default()
        });
        let manager = managers.take().unwrap().unwrap();
        let freezes = manager.group.join(ITS_OWN_SCOPE).join("cgroup.freeze");
        std::fs::write(&freezes, "1").unwrap();
        let ((), silences) = managers.silences_during(Some(&manager), || {});
        std::fs::write(&freezes, "0").unwrap();
        assert!(!silences.is_empty());
    }

    #[test]
    #[ignore = "run by nothing_is_left_of_a_check_that_was_killed, which kills it"]
    fn holds_a_manager_until_it_is_killed() {
        let manager = Manager::started().unwrap();
        sh(
            &manager,
            "systemd-run --user --quiet sleep 600; setsid -f sleep 600 > /dev/null 2>&1",
        );
        for path in [&manager.runtime, &manager.group, &manager.programs] {
            println!("{ENDS}{}", path.display());
        }
        std::thread::sleep(Duration::from_secs(120));
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "starts a systemd user manager")]
    fn nothing_is_left_of_a_check_that_was_killed() {
        let mut check = Command::new(std::env::args_os().next().unwrap())
            .args(["--ignored", "--nocapture", "--exact", HOLDS_ONE])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let left: Vec<PathBuf> = BufReader::new(check.stdout.take().unwrap())
            .lines()
            .filter_map(|line| Some(PathBuf::from(line.unwrap().split_once(ENDS)?.1)))
            .take(3)
            .collect();
        assert_eq!(left.len(), 3, "{HOLDS_ONE} did not start a manager");
        for path in &left {
            assert!(path.is_dir(), "{}", path.display());
        }
        check.kill().unwrap();
        check.wait().unwrap();
        for path in left {
            until(&format!("removed {}", path.display()), || !path.exists());
        }
    }
}
