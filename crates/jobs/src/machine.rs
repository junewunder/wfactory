use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Deserialize;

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

const HOLDS: &str = "a memory_reserve such as \"3G\", a merge_check_cpu_weight such as 400 and a [slots] table such as heavy = 2";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    memory_reserve: Option<Size>,
    merge_check_cpu_weight: Option<u32>,
    #[serde(default)]
    slots: BTreeMap<String, u32>,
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

impl MachineLimits {
    pub fn read(path: &Path, now: Timestamp) -> Result<MachineLimits, BadMachineFile> {
        LimitsNow::read(path, now).map(|limits| limits.in_effect)
    }

    pub(crate) fn read_lasting(path: &Path) -> Result<MachineLimits, BadMachineFile> {
        let bad = |why: String| BadMachineFile {
            path: path.to_path_buf(),
            why,
            holds: HOLDS,
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(MachineLimits::default());
            }
            Err(error) => return Err(bad(format!("cannot read it: {error}"))),
        };
        MachineLimits::parse(&text).map_err(bad)
    }

    pub fn parse(text: &str) -> Result<MachineLimits, String> {
        let written: Written = toml::from_str(text).map_err(|error| error.message().to_owned())?;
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

    use super::MachineLimits;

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
