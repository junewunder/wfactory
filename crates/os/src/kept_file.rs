use std::fs::{File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::Unreachable;
use crate::machine_folder::create_for_owner_alone;

const NOT_IN_PLACE_YET: &str = ".keeping-";

#[derive(Debug, Clone, Copy)]
pub(crate) struct Kind {
    pub one: &'static str,
    pub many: &'static str,
}

#[derive(Debug)]
pub(crate) struct KeptFile {
    path: PathBuf,
    _locked: File,
}

pub(crate) struct Found {
    pub name: String,
    pub path: PathBuf,
    pub text: String,
    pub keeper_gone: bool,
}

fn cannot(what: &str, path: &Path, error: &std::io::Error) -> Unreachable {
    Unreachable {
        runner: crate::A_JOB_RUNNER,
        why: format!("cannot {what} {}: {error}", path.display()),
    }
}

impl Kind {
    pub(crate) fn keep(self, dir: &Path, name: &str, text: &str) -> Result<KeptFile, Unreachable> {
        let path = dir.join(name);
        let failed =
            |error: std::io::Error| cannot(&format!("write the {}", self.one), &path, &error);
        create_for_owner_alone(dir).map_err(failed)?;
        let mut file = tempfile::Builder::new()
            .prefix(NOT_IN_PLACE_YET)
            .tempfile_in(dir)
            .map_err(failed)?;
        file.write_all(text.as_bytes()).map_err(failed)?;
        file.as_file()
            .try_lock()
            .map_err(|error| failed(error.into()))?;
        let locked = file.persist(&path).map_err(|error| failed(error.error))?;
        Ok(KeptFile {
            path,
            _locked: locked,
        })
    }

    pub(crate) fn remove(self, path: &Path) -> Result<(), Unreachable> {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(cannot(&format!("remove the {}", self.one), path, &error))
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn read(self, dir: &Path) -> Result<Vec<Found>, Unreachable> {
        let failed =
            |error: std::io::Error| cannot(&format!("list the {} in", self.many), dir, &error);
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(failed(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let in_place = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| !name.starts_with(NOT_IN_PLACE_YET));
            if let Some(name) = in_place {
                found.extend(self.read_one(name, entry.path())?);
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    fn read_one(self, name: String, path: PathBuf) -> Result<Option<Found>, Unreachable> {
        let failed =
            |error: std::io::Error| cannot(&format!("read the {}", self.one), &path, &error);
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed(error)),
        };
        let keeper_gone = match file.try_lock_shared() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        };
        let ended_meanwhile = file.metadata().map_err(failed)?.nlink() == 0;
        if ended_meanwhile {
            return Ok(None);
        }
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(failed)?;
        Ok(Some(Found {
            name,
            path,
            text,
            keeper_gone,
        }))
    }
}

impl KeptFile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}
