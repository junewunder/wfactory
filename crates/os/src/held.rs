use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::machine_folder::create_for_owner_alone;
use crate::{JobName, Memory, Unreachable};

pub const CGROUPS: &str = "/sys/fs/cgroup";
pub const MEMORY_STAT: &str = "memory.stat";
pub const READINGS_APART: SignedDuration = SignedDuration::from_secs(10);
const CHARGED: [&str; 4] = ["anon", "file", "kernel", "sock"];
const GIVEN_BACK_WHEN_NEEDED: [&str; 3] = ["active_file", "inactive_file", "slab_reclaimable"];
const HELD_PEAKS: &str = "held-peaks";
const READ_CLOSELY: &str = "read-closely";
const HAD_GAP: &str = "had-gap";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InUse {
    pub with_files: u64,
    pub held: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WithFiles {
    pub in_use: Memory,
    pub peak: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HeldPeak {
    pub bytes: u64,
    pub read_at: Timestamp,
    pub had_gap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarlierPeak {
    pub bytes: u64,
    pub counts_files: bool,
}

pub type ReadStat<'a> = &'a dyn Fn(&str) -> Result<String, String>;

pub fn parse_memory_stat(text: &str) -> Result<u64, String> {
    let field = |name: &str| -> Result<u64, String> {
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .ok_or_else(|| format!("{MEMORY_STAT} has no {name} line"))?;
        value.trim().parse().map_err(|_| {
            format!("{MEMORY_STAT} gave {name} {value:?}, which is not a number of bytes")
        })
    };
    let sum = |names: &[&str]| {
        names.iter().try_fold(0_u64, |sum, name| {
            Ok::<u64, String>(sum.saturating_add(field(name)?))
        })
    };
    Ok(sum(&CHARGED)?.saturating_sub(sum(&GIVEN_BACK_WHEN_NEEDED)?))
}

pub(crate) fn held_in(control_group: Option<&str>, stat_of: ReadStat<'_>) -> Result<u64, String> {
    match control_group {
        None | Some("") => Err(String::from("systemctl show names no ControlGroup for it")),
        Some(group) => parse_memory_stat(&stat_of(group)?),
    }
}

pub(crate) fn held_or_in_use(
    held: Result<u64, String>,
    in_use: &Memory,
) -> (Memory, Option<String>) {
    match (in_use, held) {
        (Memory::Unknown { .. }, _) => (in_use.clone(), None),
        (Memory::Known { .. }, Ok(bytes)) => (Memory::Known { bytes }, None),
        (Memory::Known { .. }, Err(why)) => (in_use.clone(), Some(why)),
    }
}

pub(crate) fn held_peaks_beside(admission_lock: &Path) -> PathBuf {
    admission_lock.with_extension(HELD_PEAKS)
}

pub(crate) fn read_held_peak(dir: &Path, name: &JobName) -> Option<HeldPeak> {
    let text = std::fs::read_to_string(dir.join(name.as_str())).ok()?;
    let mut fields = text.split_whitespace();
    Some(HeldPeak {
        bytes: fields.next()?.parse().ok()?,
        read_at: Timestamp::from_millisecond(fields.next()?.parse().ok()?).ok()?,
        had_gap: fields.next()? != READ_CLOSELY,
    })
}

pub(crate) fn write_held_peak(
    dir: &Path,
    name: &JobName,
    peak: Option<HeldPeak>,
) -> Result<(), Unreachable> {
    let path = dir.join(name.as_str());
    let failed = |error: std::io::Error| Unreachable {
        runner: crate::A_JOB_RUNNER,
        why: format!(
            "cannot keep the peak of {name} at {}: {error}",
            path.display()
        ),
    };
    let Some(peak) = peak else {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(failed(error)),
            _ => Ok(()),
        };
    };
    create_for_owner_alone(dir).map_err(failed)?;
    let mut file = tempfile::Builder::new()
        .prefix(".writing-")
        .tempfile_in(dir)
        .map_err(failed)?;
    let read = if peak.had_gap { HAD_GAP } else { READ_CLOSELY };
    writeln!(
        file,
        "{} {} {read}",
        peak.bytes,
        peak.read_at.as_millisecond()
    )
    .map_err(failed)?;
    file.persist(&path).map_err(|error| failed(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_memory_stat;

    const MB: u64 = 1_000_000;

    fn stat(cached: u64, shared: u64) -> String {
        format!(
            "anon {}\nfile {}\nkernel {}\nkernel_stack 0\nsock 0\nshmem {}\nfile_mapped 0\ninactive_anon {}\nactive_anon 0\ninactive_file {}\nactive_file {}\nunevictable 0\nslab_reclaimable {}\nslab_unreclaimable 0\n",
            60 * MB,
            (cached + shared) * MB,
            160 * MB,
            shared * MB,
            shared * MB,
            (cached - 100) * MB,
            100 * MB,
            20 * MB,
        )
    }

    #[test]
    fn a_job_with_4_3_gb_of_which_4_1_is_file_cache_holds_0_2_gb() {
        assert_eq!(parse_memory_stat(&stat(4100, 0)), Ok(200 * MB));
    }

    #[test]
    fn files_in_shared_memory_and_in_a_tmp_kept_in_memory_are_held() {
        assert_eq!(parse_memory_stat(&stat(4100, 1500)), Ok(1700 * MB));
    }

    #[test]
    fn a_stat_with_a_line_missing_or_garbled_is_unread_never_a_smaller_number() {
        for name in ["anon", "file", "kernel", "sock", "inactive_file"] {
            let text = stat(4100, 0);
            let without: String = text
                .lines()
                .filter(|line| !line.starts_with(&format!("{name} ")))
                .map(|line| format!("{line}\n"))
                .collect();
            let why = parse_memory_stat(&without).unwrap_err();
            assert_eq!(why, format!("memory.stat has no {name} line"));
        }
        let why = parse_memory_stat("anon many\n").unwrap_err();
        assert!(why.contains("not a number of bytes"), "{why}");
    }
}
