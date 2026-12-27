use std::fs;
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

use crate::admits::LOCK_IN_ITS_FOLDER;
use crate::held::held_peaks_beside;
use crate::line::line_beside;
use crate::manager_calls::ManagerCalls;
use crate::processes::Ps;
use crate::reservation::reservations_beside;
use crate::supervised_record::{JobFolder, folder_beside, lock_of, names_in};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct MachineFiles {
    pub files: Vec<PathBuf>,
    pub folders: Vec<PathBuf>,
    pub running_jobs: Vec<String>,
}

impl MachineFiles {
    pub fn kept_in(machine_folder: &Path) -> Result<MachineFiles> {
        let lock = machine_folder.join(LOCK_IN_ITS_FOLDER);
        let jobs = folder_beside(&lock);
        let mut found = MachineFiles {
            running_jobs: running_in(&jobs)?,
            ..MachineFiles::default()
        };
        for path in [
            line_beside(&lock),
            reservations_beside(&lock),
            ManagerCalls::beside(&lock).path().to_owned(),
            held_peaks_beside(&lock),
            lock_of(&jobs),
            jobs,
            lock,
        ] {
            found.take(path)?;
        }
        Ok(found)
    }

    fn take(&mut self, path: PathBuf) -> Result<()> {
        let kind = match path.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            there => there?.file_type(),
        };
        if kind.is_dir() {
            for entry in fs::read_dir(&path)? {
                self.take(entry?.path())?;
            }
            self.folders.push(path);
        } else {
            self.files.push(path);
        }
        Ok(())
    }
}

fn running_in(jobs: &Path) -> Result<Vec<String>> {
    let mut running = Vec::new();
    for name in names_in(jobs)? {
        let Some(record) = JobFolder::of(jobs, &name).read()? else {
            continue;
        };
        for process in [Some(record.kept_by), record.command]
            .into_iter()
            .flatten()
            .filter(|_| !record.is_over())
        {
            if process
                .still_runs(&Ps::default())
                .map_err(|unread| std::io::Error::other(format!("{unread:?}")))?
            {
                running.push(name.as_str().to_owned());
                break;
            }
        }
    }
    Ok(running)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::MachineFiles;
    use crate::JobName;
    use crate::supervised_record::{JobFolder, Record};

    #[test]
    fn a_job_that_runs_is_named_and_files_of_others_are_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        assert_eq!(
            MachineFiles::kept_in(&at("gone")).unwrap(),
            MachineFiles::default()
        );
        for file in ["admission.lock", "supervised-jobs.lock", "other.lock"] {
            std::fs::write(at(file), "").unwrap();
        }
        std::fs::create_dir(at("admission.line")).unwrap();
        let name = JobName::new("wf-1").unwrap();
        let record =
            Record::of_a_starting_job(Duration::ZERO, "a boot".to_owned(), BTreeMap::new());
        let folder = JobFolder::of(&at("supervised-jobs"), &name);
        folder.make(&record).unwrap();

        let found = MachineFiles::kept_in(dir.path()).unwrap();
        assert_eq!(found.running_jobs, ["wf-1"]);
        let named = |paths: &[PathBuf]| -> Vec<String> {
            paths
                .iter()
                .map(|path| path.strip_prefix(&dir).unwrap().display().to_string())
                .collect()
        };
        assert_eq!(
            named(&found.files),
            [
                "supervised-jobs.lock",
                "supervised-jobs/wf-1/record.json",
                "admission.lock"
            ]
        );
        assert_eq!(
            named(&found.folders),
            ["admission.line", "supervised-jobs/wf-1", "supervised-jobs"]
        );
    }
}
