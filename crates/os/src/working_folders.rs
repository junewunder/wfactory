use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::machine_folder::System;
use crate::run::run;

const LSOF: &str = "lsof";

pub fn working_folders(
    system: System,
    processes: &BTreeSet<u32>,
    limit: Duration,
) -> Result<BTreeMap<u32, PathBuf>, String> {
    if processes.is_empty() {
        return Ok(BTreeMap::new());
    }
    match system {
        System::Linux => Ok(processes
            .iter()
            .filter_map(|id| Some((*id, std::fs::read_link(format!("/proc/{id}/cwd")).ok()?)))
            .collect()),
        System::MacOs => told_by_lsof(processes, limit),
    }
}

fn told_by_lsof(
    processes: &BTreeSet<u32>,
    limit: Duration,
) -> Result<BTreeMap<u32, PathBuf>, String> {
    let ids: Vec<String> = processes.iter().map(u32::to_string).collect();
    let words = ["-w", "-a", "-d", "cwd", "-Fpn", "-p", &ids.join(",")].map(OsString::from);
    run(Path::new(LSOF), &words, limit)
        .map(|ran| read_folders(&ran.stdout))
        .map_err(|error| error.why())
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

    fn own_folder_told_on(system: System) -> Option<PathBuf> {
        let own = BTreeSet::from([std::process::id()]);
        let folders = working_folders(system, &own, Duration::from_secs(60)).unwrap();
        folders.into_values().next()
    }

    #[test]
    fn a_process_has_the_folder_lsof_tells() {
        assert_eq!(
            read_folders("p12\nfcwd\nn/a b\np13\nfcwd\nn/\n"),
            BTreeMap::from([(12, PathBuf::from("/a b")), (13, PathBuf::from("/"))])
        );
        if System::HERE == System::MacOs || crate::version_on_path(LSOF).is_some() {
            let here = std::env::current_dir().unwrap();
            assert_eq!(own_folder_told_on(System::MacOs), Some(here));
        }
    }

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "reads the folder of a process from /proc"
    )]
    fn a_process_has_the_folder_the_kernel_tells() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(own_folder_told_on(System::Linux), Some(here));
    }
}
