use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Serialize;
use wf::UnitId;

use crate::intake::reading::{Reading, Reference};

pub const DIRECTORY: &str = "readings";
const REFERENCE: &str = "reference.md";

#[derive(Debug, Serialize)]
pub struct Kept {
    pub reader: u32,
    pub attempt: u32,
    pub session: Option<String>,
    #[serde(flatten, serialize_with = "reading_or_invalid")]
    pub result: Result<Reading, String>,
    pub answer: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Shown<'a> {
    Reading(&'a Reading),
    Invalid(&'a str),
}

fn reading_or_invalid<S: serde::Serializer>(
    result: &Result<Reading, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match result {
        Ok(reading) => Shown::Reading(reading),
        Err(why) => Shown::Invalid(why),
    }
    .serialize(serializer)
}

pub struct Readings {
    folder: PathBuf,
}

impl Readings {
    pub fn of_unit(state_dir: &Path, unit: UnitId) -> Readings {
        Readings {
            folder: state_dir.join(DIRECTORY).join(format!("unit-{unit}")),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn begin(&self, reference: &Reference) -> Result<(), String> {
        match std::fs::remove_dir_all(&self.folder) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                return Err(self.failed("empty", &error));
            }
            _ => {}
        }
        std::fs::create_dir_all(&self.folder).map_err(|error| self.failed("create", &error))?;
        self.write(REFERENCE, &reference.render())
    }

    pub fn keep(&self, kept: &Kept) -> Result<(), String> {
        let text = serde_json::to_string_pretty(kept).map_err(|error| error.to_string())?;
        self.write(&format!("reader-{}.json", kept.reader), &text)
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        std::fs::write(self.folder.join(name), text)
            .map_err(|error| self.failed(&format!("write {name} in"), &error))
    }

    fn failed(&self, what: &str, error: &std::io::Error) -> String {
        format!("cannot {what} {}: {error}", self.folder.display())
    }
}
