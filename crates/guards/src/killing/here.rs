use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::bail;
use os::{JobName, ListedProcess, Processes, Ps, System};

const PGREP: &str = "pgrep";
const FOUND_NONE: i32 = 1;
const REFUSED_ITS_WORDS: i32 = 2;

pub trait Machine {
    fn processes(&self) -> anyhow::Result<Vec<ListedProcess>>;
    fn selected(&self, words: &[String]) -> anyhow::Result<BTreeSet<u32>>;
    fn folders(&self, processes: &BTreeSet<u32>) -> BTreeMap<u32, PathBuf>;
    fn service_of(&self, process: u32) -> Option<JobName>;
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
        os::working_folders(self.system, processes, self.limit).unwrap_or_default()
    }

    fn service_of(&self, process: u32) -> Option<JobName> {
        jobs::service_of_process_under_any_runner(process)
    }
}
