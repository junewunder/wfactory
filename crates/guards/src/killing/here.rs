use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::bail;
use os::{JobName, ListedProcess, Processes, Ps, System};

const PGREP: &str = "pgrep";
const LSOF: &str = "lsof";
const FOUND_NONE: i32 = 1;
const REFUSED_ITS_WORDS: i32 = 2;

pub trait Machine {
    fn processes(&self) -> anyhow::Result<Vec<ListedProcess>>;
    fn selected(&self, words: &[String]) -> anyhow::Result<BTreeSet<u32>>;
    fn folders(&self, processes: &BTreeSet<u32>) -> BTreeMap<u32, PathBuf>;
    fn job_of(&self, process: u32) -> Option<JobName>;
}

pub struct ThisMachine {
    pub system: System,
    pub limit: Duration,
}

impl Machine for ThisMachine {
    fn processes(&self) -> anyhow::Result<Vec<ListedProcess>> {
        Ok(Ps::default().list()?)
    }

    fn selected(&self, words: &[String]) -> anyhow::Result<BTreeSet<u32>> {
        let words: Vec<OsString> = words.iter().map(OsString::from).collect();
        let ran = os::run(Path::new(PGREP), &words, self.limit)
            .map_err(|error| anyhow::anyhow!(error.why()))?;
        match ran.code {
            Some(0) => Ok(ran
                .stdout
                .split_whitespace()
                .filter_map(|id| id.parse().ok())
                .collect()),
            Some(FOUND_NONE | REFUSED_ITS_WORDS) => Ok(BTreeSet::new()),
            _ => bail!("pgrep did not say what matches: {}", ran.stderr.trim()),
        }
    }

    fn folders(&self, processes: &BTreeSet<u32>) -> BTreeMap<u32, PathBuf> {
        match self.system {
            System::Linux => processes
                .iter()
                .filter_map(|id| Some((*id, std::fs::read_link(format!("/proc/{id}/cwd")).ok()?)))
                .collect(),
            System::MacOs => folders_told_by_lsof(processes, self.limit),
        }
    }

    fn job_of(&self, process: u32) -> Option<JobName> {
        jobs::job_runner().ok()?.job_of_process(process)
    }
}

fn folders_told_by_lsof(processes: &BTreeSet<u32>, limit: Duration) -> BTreeMap<u32, PathBuf> {
    if processes.is_empty() {
        return BTreeMap::new();
    }
    let ids: Vec<String> = processes.iter().map(u32::to_string).collect();
    let words = ["-w", "-a", "-d", "cwd", "-Fpn", "-p", &ids.join(",")].map(OsString::from);
    os::run(Path::new(LSOF), &words, limit)
        .map(|ran| read_folders(&ran.stdout))
        .unwrap_or_default()
}

fn read_folders(fields: &str) -> BTreeMap<u32, PathBuf> {
    let mut folders = BTreeMap::new();
    let mut process = None;
    for field in fields.lines() {
        if let Some(id) = field.strip_prefix('p') {
            process = id.parse().ok();
        } else if let (Some(process), Some(folder)) = (process, field.strip_prefix('n')) {
            folders.insert(process, PathBuf::from(folder));
        }
    }
    folders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_has_the_same_folder_by_lsof_as_by_the_kernel() {
        assert_eq!(
            read_folders("p12\nfcwd\nn/a b\np13\nfcwd\nn/\n"),
            BTreeMap::from([(12, PathBuf::from("/a b")), (13, PathBuf::from("/"))])
        );
        let own = BTreeSet::from([std::process::id()]);
        let told = |system| {
            let limit = Duration::from_secs(60);
            ThisMachine { system, limit }.folders(&own)
        };
        let here = std::env::current_dir().unwrap();
        assert_eq!(told(System::Linux).into_values().next(), Some(here.clone()));
        if os::version_on_path(LSOF).is_some() {
            assert_eq!(told(System::MacOs).into_values().next(), Some(here));
        }
    }
}
