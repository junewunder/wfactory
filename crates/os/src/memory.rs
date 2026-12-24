use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "memory", rename_all = "snake_case")]
pub enum Memory {
    Known { bytes: u64 },
    Unknown { why: String },
}

impl Memory {
    pub fn known(&self) -> Option<u64> {
        match self {
            Memory::Known { bytes } => Some(*bytes),
            Memory::Unknown { .. } => None,
        }
    }
}

pub const MEMINFO: &str = "/proc/meminfo";
pub const AVAILABLE_FIELD: &str = "MemAvailable:";

pub fn parse_meminfo(text: &str) -> Memory {
    let Some(line) = text.lines().find(|line| line.starts_with(AVAILABLE_FIELD)) else {
        return Memory::Unknown {
            why: format!("{MEMINFO} has no {AVAILABLE_FIELD} line"),
        };
    };
    let words: Vec<&str> = line[AVAILABLE_FIELD.len()..].split_whitespace().collect();
    match words[..] {
        [number, "kB"] => match number.parse::<u64>() {
            Ok(kib) => Memory::Known {
                bytes: kib.saturating_mul(1024),
            },
            Err(_) => Memory::Unknown {
                why: format!("{MEMINFO} gave {line:?}, which is not a number of kB"),
            },
        },
        _ => Memory::Unknown {
            why: format!("{MEMINFO} gave {line:?}, which is not a number of kB"),
        },
    }
}

pub fn read_meminfo(path: &Path, limit: Duration) -> Memory {
    match read_within(path, limit) {
        Ok(text) => parse_meminfo(&text),
        Err(why) => Memory::Unknown { why },
    }
}

pub(crate) fn read_within(path: &Path, limit: Duration) -> Result<String, String> {
    let (sender, receiver) = mpsc::channel();
    let owned = path.to_path_buf();
    std::thread::spawn(move || {
        let _ = sender.send(std::fs::read_to_string(&owned));
    });
    match receiver.recv_timeout(limit) {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(error)) => Err(format!("cannot read {}: {error}", path.display())),
        Err(_) => Err(format!(
            "{} gave no answer within {limit:?}",
            path.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{Memory, parse_meminfo};

    const MEMINFO: &str = "MemTotal:       32107812 kB
MemFree:          691352 kB
MemAvailable:    6205824 kB
Buffers:             548 kB
";

    #[test]
    fn available_is_mem_available_never_mem_free() {
        assert_eq!(
            parse_meminfo(MEMINFO),
            Memory::Known {
                bytes: 6_205_824 * 1024
            }
        );
    }

    #[test]
    fn a_meminfo_without_a_readable_mem_available_is_unknown_never_zero() {
        for text in [
            "",
            "MemTotal: 1 kB\nMemFree: 1 kB\n",
            "MemAvailable: lots kB\n",
            "MemAvailable: 12\n",
        ] {
            assert!(
                matches!(parse_meminfo(text), Memory::Unknown { .. }),
                "{text:?}"
            );
        }
    }
}
