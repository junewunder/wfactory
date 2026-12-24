use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::io::{ErrorKind, Write};
use std::marker::PhantomData;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::guidance::as_comments;
use crate::id::{Kind, Numbered};
use crate::{Error, Problem, Problems};

const EXTENSION: &str = "toml";

pub trait Filed: Serialize + DeserializeOwned {
    type Kind: Kind;
    const GUIDANCE_WHEN_NEW: &'static str = "";

    fn id(&self) -> Numbered<Self::Kind>;
}

#[derive(Debug, Clone)]
pub struct Files<T> {
    directory: PathBuf,
    holds: PhantomData<T>,
}

pub struct Loaded<T: Filed> {
    pub ids: BTreeSet<Numbered<T::Kind>>,
    pub records: BTreeMap<Numbered<T::Kind>, T>,
    pub problems: Vec<Problem>,
}

impl<T: Filed> Loaded<T> {
    pub fn sound(self) -> Result<BTreeMap<Numbered<T::Kind>, T>, Problems> {
        Problems::none_in(self.problems)?;
        Ok(self.records)
    }
}

impl<T: Filed> Files<T> {
    pub fn in_directory(directory: PathBuf) -> Files<T> {
        Files {
            directory,
            holds: PhantomData,
        }
    }

    pub fn path(&self, id: Numbered<T::Kind>) -> PathBuf {
        path_in(&self.directory, id)
    }

    pub fn load(&self) -> Loaded<T> {
        let mut problems = Vec::new();
        let ids = self.ids(&mut problems);
        let mut records = BTreeMap::new();
        for &id in &ids {
            match read_toml::<T>(self.path(id), T::Kind::NOUN) {
                Ok(record) => {
                    if record.id() != id {
                        problems.push(Problem::OtherId {
                            path: self.path(id),
                            says: record.id().to_string(),
                        });
                    }
                    records.insert(id, record);
                }
                Err(problem) => problems.push(problem),
            }
        }
        problems.extend(self.gaps(&ids));
        Loaded {
            ids,
            records,
            problems,
        }
    }

    pub fn add_unless_taken(&self, record: &T) -> Result<bool, Error> {
        std::fs::create_dir_all(&self.directory)
            .map_err(|why| Error::io("create", &self.directory, why))?;
        let path = self.path(record.id());
        match self
            .written(record, T::GUIDANCE_WHEN_NEW)?
            .persist_noclobber(&path)
        {
            Ok(_) => Ok(true),
            Err(taken) if taken.error.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(failed) => Err(Error::io("write", &path, failed.error)),
        }
    }

    pub fn replace(&self, record: &T) -> Result<(), Error> {
        let path = self.path(record.id());
        self.written(record, "")?
            .persist(&path)
            .map_err(|failed| Error::io("write", &path, failed.error))?;
        Ok(())
    }

    fn gaps(&self, ids: &BTreeSet<Numbered<T::Kind>>) -> Vec<Problem> {
        let Some(restore) = T::Kind::RESTORE else {
            return Vec::new();
        };
        let mut expected = Numbered::FIRST;
        let mut gaps = Vec::new();
        for &id in ids {
            if let Some(last) = id.previous().filter(|last| *last >= expected) {
                gaps.push(Problem::Gap {
                    path: self.path(expected),
                    first: expected.to_string(),
                    last: last.to_string(),
                    before: id.to_string(),
                    advice: format!(
                        "ids run from {} with no gap, so {restore}",
                        Numbered::<T::Kind>::FIRST
                    ),
                });
            }
            expected = id.next();
        }
        gaps
    }

    fn ids(&self, problems: &mut Vec<Problem>) -> BTreeSet<Numbered<T::Kind>> {
        let mut ids = BTreeSet::new();
        for (path, stem) in stems(&self.directory, problems) {
            match stem.parse() {
                Ok(id) => {
                    ids.insert(id);
                }
                Err(why) => problems.push(Problem::BadFileName {
                    path,
                    noun: T::Kind::NOUN,
                    why,
                }),
            }
        }
        ids
    }

    fn written(&self, record: &T, guidance: &str) -> Result<tempfile::NamedTempFile, Error> {
        let text = toml::to_string_pretty(record).map_err(|why| Error::Unwritten {
            id: record.id().to_string(),
            why,
        })?;
        temporary(&self.directory, &(as_comments(guidance) + &text))
    }
}

pub fn replace_text(directory: &Path, path: &Path, text: &str) -> Result<(), Error> {
    temporary(directory, text)?
        .persist(path)
        .map_err(|failed| Error::io("write", path, failed.error))?;
    Ok(())
}

fn temporary(directory: &Path, text: &str) -> Result<tempfile::NamedTempFile, Error> {
    let write = || {
        let mut file = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o666))
            .tempfile_in(directory)?;
        file.write_all(text.as_bytes())?;
        Ok(file)
    };
    write().map_err(|why| Error::io("write in", directory, why))
}

pub fn path_in(directory: &Path, name: impl Display) -> PathBuf {
    directory.join(format!("{name}.{EXTENSION}"))
}

pub fn stems(directory: &Path, problems: &mut Vec<Problem>) -> Vec<(PathBuf, String)> {
    let unreadable = |why| Problem::Unreadable {
        path: directory.to_path_buf(),
        why,
    };
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(why) if why.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(why) => {
            problems.push(unreadable(why));
            return Vec::new();
        }
    };
    let mut stems = Vec::new();
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(why) => {
                problems.push(unreadable(why));
                continue;
            }
        };
        if path.extension().is_none_or(|found| found != EXTENSION) {
            continue;
        }
        let stem = path.file_stem().unwrap_or_default();
        let stem = stem.to_string_lossy().into_owned();
        stems.push((path, stem));
    }
    stems
}

pub fn read_toml<T: DeserializeOwned>(path: PathBuf, noun: &'static str) -> Result<T, Problem> {
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(why) => return Err(Problem::Unreadable { path, why }),
    };
    parse_toml(path, noun, &text)
}

pub fn parse_toml<T: DeserializeOwned>(
    path: PathBuf,
    noun: &'static str,
    text: &str,
) -> Result<T, Problem> {
    toml::from_str(text).map_err(|why| Problem::Unparsed {
        path,
        noun,
        why: Box::new(why),
    })
}

impl Error {
    pub(crate) fn io(doing: &'static str, path: &Path, why: std::io::Error) -> Error {
        Error::Io {
            doing,
            path: path.to_path_buf(),
            why,
        }
    }
}
