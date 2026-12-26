use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Answer, Refused, shows};

pub const CALLS: &str = "calls";
pub const KNOWN: &str = "known";
pub const ASKED: &str = "known/asked";
pub const CHANGED: &str = "known/changed";
pub const WENT_WRONG: &str = "known/went-wrong";
const IS_THE_FAKES_OWN: [&str; 2] = [CALLS, KNOWN];

static A_CHANGE_WAS_MADE: AtomicBool = AtomicBool::new(false);

pub fn a_change_was_made() -> bool {
    A_CHANGE_WAS_MADE.load(Ordering::Relaxed)
}

fn is_changed(name: &str) {
    let first = name.split('/').next().unwrap_or_default();
    if !IS_THE_FAKES_OWN.contains(&first) {
        A_CHANGE_WAS_MADE.store(true, Ordering::Relaxed);
    }
}

pub struct State(pub PathBuf);

pub struct Entry {
    pub name: String,
    pub is_folder: bool,
}

impl State {
    pub fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn has(&self, name: &str) -> bool {
        self.at(name).is_file()
    }

    pub fn bytes(&self, name: &str) -> Answer<Option<Vec<u8>>> {
        let path = self.at(name);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Refused::because(format!(
                "the fake gh cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    pub fn text(&self, name: &str) -> Answer<Option<String>> {
        let bytes = self.bytes(name)?;
        Ok(bytes.map(|bytes| {
            let text = String::from_utf8_lossy(&bytes);
            text.trim_end_matches('\n').to_owned()
        }))
    }

    pub fn text_or(&self, name: &str, otherwise: &str) -> Answer<String> {
        let text = self.text(name)?;
        Ok(text.unwrap_or_else(|| otherwise.to_owned()))
    }

    pub fn needed(&self, name: &str) -> Answer<String> {
        self.text(name)?.ok_or_else(|| self.lacks(name))
    }

    fn lacks(&self, name: &str) -> Refused {
        Refused::because(format!(
            "the fake gh needs {}, which is not there",
            self.at(name).display()
        ))
    }

    pub fn first_line(&self, name: &str) -> Answer<String> {
        Ok(first_line_of(&self.text_or(name, "")?))
    }

    pub fn write(&self, name: &str, text: &str) -> Answer {
        is_changed(name);
        Ok(std::fs::write(self.at(name), text)?)
    }

    pub fn append(&self, name: &str, text: &str) -> Answer {
        is_changed(name);
        let mut file = File::options()
            .append(true)
            .create(true)
            .open(self.at(name))?;
        Ok(file.write_all(text.as_bytes())?)
    }

    pub fn remove(&self, name: &str) -> Answer {
        match std::fs::remove_file(self.at(name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            Err(_) => Ok(()),
            Ok(()) => {
                is_changed(name);
                Ok(())
            }
        }
    }

    pub fn makes_folder(&self, name: &str) -> Answer {
        Ok(std::fs::create_dir_all(self.at(name))?)
    }

    pub fn entries(&self, folder: &str) -> Answer<Vec<Entry>> {
        let read = match std::fs::read_dir(self.at(folder)) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            read => read?,
        };
        let mut entries = Vec::new();
        for entry in read {
            let entry = entry?;
            entries.push(Entry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_folder: entry.path().is_dir(),
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    pub fn files_in(&self, folder: &str) -> Answer<Vec<String>> {
        let entries = self.entries(folder)?.into_iter();
        let files = entries.filter(|entry| !entry.is_folder);
        Ok(files
            .map(|entry| format!("{folder}/{}", entry.name))
            .collect())
    }

    pub fn shows(&self, name: &str) -> Answer {
        shows(self.bytes(name)?.ok_or_else(|| self.lacks(name))?)
    }

    pub fn shows_if_there(&self, name: &str) -> Answer {
        shows(self.bytes(name)?.unwrap_or_default())
    }

    pub fn refuses_as_told_in(&self, name: &str) -> Answer {
        match self.bytes(name)? {
            Some(said) => Err(Refused::saying(said)),
            None => Ok(()),
        }
    }

    pub fn locked(&self) -> Answer<File> {
        let lock = File::options()
            .append(true)
            .create(true)
            .open(self.at("lock"))?;
        lock.lock()?;
        Ok(lock)
    }
}

pub fn first_line_of(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
}
