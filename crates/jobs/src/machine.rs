use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const MACHINE_FILE: &str = "wf/machine.toml";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MachineLimits {
    pub memory_reserve: Option<u64>,
    pub slots: BTreeMap<String, u32>,
}

#[derive(Debug, thiserror::Error)]
#[error(
    "{path}: {why}. It holds a memory_reserve such as \"3G\" and a [slots] table such as heavy = 2; fix it or remove it"
)]
pub struct BadMachineFile {
    pub path: PathBuf,
    pub why: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    memory_reserve: Option<Size>,
    #[serde(default)]
    slots: BTreeMap<String, u32>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Size {
    Bytes(u64),
    Words(String),
}

pub fn machine_file() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    config.join(MACHINE_FILE)
}

impl MachineLimits {
    pub fn read(path: &Path) -> Result<MachineLimits, BadMachineFile> {
        let bad = |why: String| BadMachineFile {
            path: path.to_path_buf(),
            why,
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
        Ok(MachineLimits {
            memory_reserve,
            slots: written.slots,
        })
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

    use super::MachineLimits;

    #[test]
    fn a_machine_file_names_its_reserve_and_slot_capacities() {
        assert_eq!(
            MachineLimits::parse("memory_reserve = \"4G\"\n[slots]\nheavy = 2\n").unwrap(),
            MachineLimits {
                memory_reserve: Some(4 << 30),
                slots: BTreeMap::from([(String::from("heavy"), 2)]),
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
    fn a_missing_machine_file_sets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            MachineLimits::read(&dir.path().join("machine.toml")).unwrap(),
            MachineLimits::default()
        );
    }
}
