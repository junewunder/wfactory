use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use os::{RunnerKind, System};
use serde::{Deserialize, Serialize};

use crate::LimitsNow;

pub const MACHINE_FILE: &str = "wf/machine.toml";
pub const USUAL_CPU_WEIGHT: u32 = 100;
pub const CPU_WEIGHT_THAT_GIVES_WAY: u32 = USUAL_CPU_WEIGHT / 5;
pub const DEFAULT_MERGE_CHECK_CPU_WEIGHT: u32 = 4 * USUAL_CPU_WEIGHT;
pub const MOST_CPU_WEIGHT: u32 = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineLimits {
    pub memory_reserve: Option<u64>,
    pub slots: BTreeMap<String, u32>,
    pub merge_check_cpu_weight: Option<u32>,
}

#[derive(Debug, thiserror::Error)]
#[error("{path}: {why}. It holds {holds}; fix it or remove it")]
pub struct BadMachineFile {
    pub path: PathBuf,
    pub why: String,
    pub holds: &'static str,
}

const HOLDS: &str = "a memory_reserve such as \"3G\", a merge_check_cpu_weight such as 400, a job_runner, which is \"systemd\" or \"supervisor\", and a [slots] table such as heavy = 2";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    memory_reserve: Option<Size>,
    merge_check_cpu_weight: Option<u32>,
    job_runner: Option<String>,
    #[serde(default)]
    slots: BTreeMap<String, u32>,
}

#[derive(Deserialize)]
struct WrittenRunner {
    job_runner: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Size {
    Bytes(u64),
    Words(String),
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"))
}

pub fn machine_file() -> PathBuf {
    config_dir().join(MACHINE_FILE)
}

fn read_with<T>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, BadMachineFile> {
    let text = match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        text => text.map_err(|error| format!("cannot read it: {error}")),
    };
    text.and_then(|text| parse(&text))
        .map_err(|why| BadMachineFile {
            path: path.to_path_buf(),
            why,
            holds: HOLDS,
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "why", rename_all = "snake_case")]
pub enum WhyThisRunner {
    MachineFile { file: PathBuf },
    NoUserManager { seen: String },
    UsualHere,
    PickedByThisProgram,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunnerPicked {
    pub runner: &'static str,
    #[serde(flatten)]
    pub why: WhyThisRunner,
}

impl Display for RunnerPicked {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "jobs run under {}, ", self.runner)?;
        match &self.why {
            WhyThisRunner::MachineFile { file } => {
                write!(f, "as job_runner in {} says", file.display())
            }
            WhyThisRunner::NoUserManager { seen } => write!(
                f,
                "wf's own runner, as this user has no service manager here ({seen}). A job_runner line in {} decides instead",
                machine_file().display()
            ),
            WhyThisRunner::UsualHere => f.write_str("the usual job runner on this system"),
            WhyThisRunner::PickedByThisProgram => f.write_str("which this program picks itself"),
        }
    }
}

pub(crate) type NoUserManager<'a> = &'a dyn Fn() -> Option<String>;

fn picked(written: Option<&str>, system: System) -> Result<Option<RunnerKind>, String> {
    let Some(word) = written else {
        return Ok(None);
    };
    let kind: RunnerKind = word
        .parse()
        .map_err(|why| format!("job_runner = {word:?}: {why}"))?;
    if kind.runs_on(system) {
        Ok(Some(kind))
    } else {
        Err(format!(
            "job_runner = {word:?} cannot run jobs on macOS, which has no systemd: take the line out, and jobs run under {:?}",
            RunnerKind::usual_on(system).in_a_word()
        ))
    }
}

pub(crate) fn runner_for(
    path: &Path,
    no_user_manager: NoUserManager<'_>,
) -> Result<(RunnerKind, WhyThisRunner), BadMachineFile> {
    let written = read_with(path, |text| runner_in(text, System::HERE))?;
    Ok(match written {
        Some(kind) => {
            let file = path.to_path_buf();
            (kind, WhyThisRunner::MachineFile { file })
        }
        None => runner_not_named(System::HERE, no_user_manager),
    })
}

fn runner_not_named(
    system: System,
    no_user_manager: NoUserManager<'_>,
) -> (RunnerKind, WhyThisRunner) {
    let usual = RunnerKind::usual_on(system);
    let seen = (usual == RunnerKind::Systemd)
        .then(no_user_manager)
        .flatten();
    match seen {
        Some(seen) => (
            RunnerKind::Supervisor,
            WhyThisRunner::NoUserManager { seen },
        ),
        None => (usual, WhyThisRunner::UsualHere),
    }
}

fn runner_in(text: &str, system: System) -> Result<Option<RunnerKind>, String> {
    let written: WrittenRunner =
        toml::from_str(text).map_err(|error| error.message().to_owned())?;
    picked(written.job_runner.as_deref(), system)
}

impl MachineLimits {
    pub fn read(path: &Path, now: Timestamp) -> Result<MachineLimits, BadMachineFile> {
        LimitsNow::read(path, now).map(|limits| limits.in_effect)
    }

    pub(crate) fn read_lasting(path: &Path) -> Result<MachineLimits, BadMachineFile> {
        read_with(path, MachineLimits::parse)
    }

    pub fn parse(text: &str) -> Result<MachineLimits, String> {
        let written: Written = toml::from_str(text).map_err(|error| error.message().to_owned())?;
        picked(written.job_runner.as_deref(), System::HERE)?;
        let memory_reserve = match written.memory_reserve {
            None => None,
            Some(Size::Bytes(bytes)) => Some(bytes),
            Some(Size::Words(words)) => Some(parse_size(&words)?),
        };
        if let Some(bad) = written.slots.keys().find(|slot| !is_slot_name(slot)) {
            return Err(format!("{bad:?} {SLOT_NAME_RULE}"));
        }
        if let Some(weight) = written
            .merge_check_cpu_weight
            .filter(|weight| *weight > MOST_CPU_WEIGHT)
        {
            return Err(format!(
                "merge_check_cpu_weight = {weight} is past {MOST_CPU_WEIGHT}, the most systemd takes: use 1 to {MOST_CPU_WEIGHT}, where every other job has {USUAL_CPU_WEIGHT}, or 0 to give a merge check no weight of its own"
            ));
        }
        Ok(MachineLimits {
            memory_reserve,
            slots: written.slots,
            merge_check_cpu_weight: written.merge_check_cpu_weight,
        })
    }

    pub fn cpu_weight_of_a_merge_check(&self) -> Option<u32> {
        Some(
            self.merge_check_cpu_weight
                .unwrap_or(DEFAULT_MERGE_CHECK_CPU_WEIGHT),
        )
        .filter(|weight| *weight > 0)
    }
}

pub const SLOT_NAME_RULE: &str =
    "is not a slot name: use 1 to 40 of a-z, 0-9 and -, starting with a letter";

pub fn is_slot_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 40
        && bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub fn parse_size(text: &str) -> Result<u64, String> {
    let refused = || format!("{text:?} is not a size such as 512M, 2G or 1048576");
    let (digits, shift) = match text.strip_suffix(['K', 'M', 'G', 'T']) {
        Some(digits) => {
            let shift = match text.chars().last() {
                Some('K') => 10,
                Some('M') => 20,
                Some('G') => 30,
                _ => 40,
            };
            (digits, shift)
        }
        None => (text, 0),
    };
    let number: u64 = digits.parse().map_err(|_| refused())?;
    if number == 0 {
        return Err(format!("{text:?} is not a positive size"));
    }
    number
        .checked_shl(shift)
        .filter(|bytes| bytes >> shift == number)
        .ok_or_else(refused)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use jiff::Timestamp;

    use os::{RunnerKind, System};

    use super::{MachineLimits, WhyThisRunner, runner_for, runner_in, runner_not_named};

    #[test]
    fn the_machine_file_picks_the_job_runner_and_without_that_line_the_system_does() {
        let picks = |text: &str, system| {
            runner_in(text, system)
                .map(|written| written.unwrap_or_else(|| runner_not_named(system, &|| None).0))
        };
        for (text, on_linux, on_a_mac) in [
            ("", RunnerKind::Systemd, RunnerKind::Supervisor),
            (
                "memory_reserve = \"4G\"\nnot_a_key = 1\n",
                RunnerKind::Systemd,
                RunnerKind::Supervisor,
            ),
            (
                "job_runner = \"supervisor\"\n[slots]\nheavy = 1\n",
                RunnerKind::Supervisor,
                RunnerKind::Supervisor,
            ),
        ] {
            assert_eq!(picks(text, System::Linux), Ok(on_linux), "{text}");
            assert_eq!(picks(text, System::MacOs), Ok(on_a_mac), "{text}");
        }
        let systemd = "job_runner = \"systemd\"";
        assert_eq!(picks(systemd, System::Linux), Ok(RunnerKind::Systemd));
        assert_eq!(
            picks(systemd, System::MacOs).unwrap_err(),
            "job_runner = \"systemd\" cannot run jobs on macOS, which has no systemd: take the line out, and jobs run under \"supervisor\""
        );
        assert_eq!(
            picks("job_runner = \"launchd\"", System::Linux).unwrap_err(),
            "job_runner = \"launchd\": \"launchd\" is no job runner: use \"systemd\" or \"supervisor\""
        );
    }

    #[test]
    fn a_user_with_no_service_manager_gets_the_supervisor_unless_the_machine_file_names_a_runner() {
        let none = || Some(String::from("nothing there"));
        let seen = String::from("nothing there");
        assert_eq!(
            runner_not_named(System::Linux, &none),
            (
                RunnerKind::Supervisor,
                WhyThisRunner::NoUserManager { seen }
            )
        );
        assert_eq!(
            runner_not_named(System::MacOs, &none),
            (RunnerKind::Supervisor, WhyThisRunner::UsualHere)
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("machine.toml");
        std::fs::write(&file, "job_runner = \"supervisor\"").unwrap();
        assert_eq!(
            runner_for(&file, &|| panic!("the file decides, so nobody looks")).unwrap(),
            (RunnerKind::Supervisor, WhyThisRunner::MachineFile { file })
        );
    }

    #[test]
    fn a_file_with_a_job_runner_still_gives_its_limits_and_one_with_an_unknown_runner_none() {
        let limits = MachineLimits::parse("job_runner = \"supervisor\"\nmemory_reserve = 5\n");
        assert_eq!(limits.unwrap().memory_reserve, Some(5));
        assert!(MachineLimits::parse("job_runner = \"launchd\"").is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machine.toml");
        assert_eq!(
            runner_for(&path, &|| None).unwrap(),
            (RunnerKind::usual_on(System::HERE), WhyThisRunner::UsualHere)
        );
        std::fs::write(&path, "job_runner = \"launchd\"").unwrap();
        let refused = runner_for(&path, &|| None).unwrap_err().to_string();
        assert!(
            refused.starts_with(&format!("{}: job_runner = ", path.display())),
            "{refused}"
        );
    }

    #[test]
    fn a_machine_file_names_its_reserve_and_slot_capacities() {
        assert_eq!(
            MachineLimits::parse("memory_reserve = \"4G\"\n[slots]\nheavy = 2\n").unwrap(),
            MachineLimits {
                memory_reserve: Some(4 << 30),
                slots: BTreeMap::from([(String::from("heavy"), 2)]),
                merge_check_cpu_weight: None,
            }
        );
        assert_eq!(
            MachineLimits::parse("memory_reserve = 0")
                .unwrap()
                .memory_reserve,
            Some(0)
        );
        assert_eq!(MachineLimits::parse("").unwrap(), MachineLimits::default());
    }

    #[test]
    fn a_machine_file_with_a_misspelt_key_or_bad_size_is_refused() {
        assert!(MachineLimits::parse("slot = 1").is_err());
        assert!(MachineLimits::parse("memory_reserve = \"lots\"").is_err());
        assert!(MachineLimits::parse("[slots]\nheavy = -1").is_err());
        assert_eq!(
            MachineLimits::parse("[slots]\n\"a,b\" = 1").unwrap_err(),
            "\"a,b\" is not a slot name: use 1 to 40 of a-z, 0-9 and -, starting with a letter"
        );
    }

    #[test]
    fn a_merge_check_weighs_as_much_as_four_other_jobs_unless_the_machine_file_says_otherwise() {
        let weight = |text: &str| {
            MachineLimits::parse(text).map(|limits| limits.cpu_weight_of_a_merge_check())
        };
        assert_eq!(weight(""), Ok(Some(400)));
        assert_eq!(weight("merge_check_cpu_weight = 900"), Ok(Some(900)));
        assert_eq!(weight("merge_check_cpu_weight = 10000"), Ok(Some(10_000)));
        assert_eq!(weight("merge_check_cpu_weight = 0"), Ok(None));
        assert!(weight("merge_check_cpu_weight = -1").is_err());
        assert_eq!(
            weight("merge_check_cpu_weight = 10001").unwrap_err(),
            "merge_check_cpu_weight = 10001 is past 10000, the most systemd takes: use 1 to 10000, where every other job has 100, or 0 to give a merge check no weight of its own"
        );
    }

    #[test]
    fn a_missing_machine_file_sets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            MachineLimits::read(&dir.path().join("machine.toml"), Timestamp::UNIX_EPOCH).unwrap(),
            MachineLimits::default()
        );
    }
}
