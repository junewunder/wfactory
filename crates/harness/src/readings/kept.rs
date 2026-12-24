use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wf::UnitId;

use crate::intake::reading::{Grade, Reading, Reference};

pub const DIRECTORY: &str = "readings";
const REFERENCE: &str = "reference.md";
const READER: &str = "reader-";
const GRADE: &str = "grade-";
const ENDING: &str = ".json";

#[derive(Debug, Serialize, Deserialize)]
pub struct Kept {
    pub reader: u32,
    pub attempt: u32,
    pub session: Option<String>,
    #[serde(flatten)]
    pub result: Understood,
    pub answer: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Understood {
    Reading(Reading),
    Invalid(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub struct KeptGrade {
    pub reader: u32,
    pub unit: UnitId,
    pub attempt: u32,
    pub session: Option<String>,
    #[serde(flatten)]
    pub result: Graded,
    pub answer: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Graded {
    Grade(Grade),
    Invalid(String),
}

impl Understood {
    pub fn why_invalid(&self) -> Option<&str> {
        match self {
            Understood::Reading(_) => None,
            Understood::Invalid(why) => Some(why),
        }
    }
}

impl Graded {
    pub fn why_invalid(&self) -> Option<&str> {
        match self {
            Graded::Grade(_) => None,
            Graded::Invalid(why) => Some(why),
        }
    }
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
        self.write_json(&format!("{READER}{}{ENDING}", kept.reader), kept)
    }

    pub fn keep_grade(&self, kept: &KeptGrade) -> Result<(), String> {
        self.write_json(&format!("{GRADE}{}{ENDING}", kept.reader), kept)
    }

    pub fn reference(&self) -> Result<String, String> {
        self.read(REFERENCE)
    }

    pub fn kept(&self) -> Result<Vec<Kept>, String> {
        let mut kept: Vec<Kept> = self.all(READER)?;
        kept.sort_unstable_by_key(|kept| kept.reader);
        Ok(kept)
    }

    pub fn grades(&self) -> Result<Vec<KeptGrade>, String> {
        let mut grades: Vec<KeptGrade> = self.all(GRADE)?;
        grades.sort_unstable_by_key(|grade| grade.reader);
        Ok(grades)
    }

    pub fn drop_grades(&self) -> Result<(), String> {
        for name in self.names(GRADE)? {
            std::fs::remove_file(self.folder.join(&name))
                .map_err(|error| self.failed(&format!("remove {name} from"), &error))?;
        }
        Ok(())
    }

    fn all<T: DeserializeOwned>(&self, starts: &str) -> Result<Vec<T>, String> {
        self.names(starts)?
            .iter()
            .map(|name| {
                serde_json::from_str(&self.read(name)?).map_err(|error| {
                    format!("cannot read {name} in {}: {error}", self.folder.display())
                })
            })
            .collect()
    }

    fn names(&self, starts: &str) -> Result<Vec<String>, String> {
        let names = std::fs::read_dir(&self.folder)
            .and_then(|entries| {
                entries
                    .map(|entry| Ok(entry?.file_name().into_string().ok()))
                    .collect::<std::io::Result<Vec<Option<String>>>>()
            })
            .map_err(|error| self.failed("list", &error))?;
        Ok(names
            .into_iter()
            .flatten()
            .filter(|name| name.starts_with(starts) && name.ends_with(ENDING))
            .collect())
    }

    fn read(&self, name: &str) -> Result<String, String> {
        std::fs::read_to_string(self.folder.join(name))
            .map_err(|error| self.failed(&format!("read {name} in"), &error))
    }

    fn write_json(&self, name: &str, kept: &impl Serialize) -> Result<(), String> {
        let text = serde_json::to_string_pretty(kept).map_err(|error| error.to_string())?;
        self.write(name, &text)
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        std::fs::write(self.folder.join(name), text)
            .map_err(|error| self.failed(&format!("write {name} in"), &error))
    }

    fn failed(&self, what: &str, error: &std::io::Error) -> String {
        format!("cannot {what} {}: {error}", self.folder.display())
    }
}
