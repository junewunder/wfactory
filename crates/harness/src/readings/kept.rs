use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use facts::{Goes, Held, Place};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use wf::UnitId;
use wf::anyhow::{self, Context};

use crate::intake::reading::{Grade, Reading, Reference};

pub const DIRECTORY: &str = "readings";
const REFERENCE: &str = "reference.md";
const READER: &str = "reader-";
const GRADE: &str = "grade-";
const ENDING: &str = ".json";
const OF_UNIT: &str = "unit-";
const PARTIAL: &str = "partial";
const PARTIAL_ENDING: &str = ".partial";
pub const FORGOTTEN: &str = "it was forgotten on request with facts forget";

pub const READINGS: Place = Place {
    name: "readings",
    path: DIRECTORY,
    holds: "what each reader of an issue and each grader of a reading handed in",
    typed_by_a_person: false,
    count,
    remove,
};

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
            folder: state_dir.join(DIRECTORY).join(format!("{OF_UNIT}{unit}")),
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
        for name in self.names(GRADE, ENDING)? {
            std::fs::remove_file(self.folder.join(&name))
                .map_err(|error| self.failed(&format!("remove {name} from"), &error))?;
        }
        Ok(())
    }

    fn all<T: DeserializeOwned>(&self, starts: &str) -> Result<Vec<T>, String> {
        self.names(starts, ENDING)?
            .iter()
            .map(|name| {
                serde_json::from_str(&self.read(name)?).map_err(|error| {
                    format!("cannot read {name} in {}: {error}", self.folder.display())
                })
            })
            .collect()
    }

    fn names(&self, starts: &str, ends: &str) -> Result<Vec<String>, String> {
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
            .filter(|name| name.starts_with(starts) && name.ends_with(ends))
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
        let path = self.folder.join(name);
        let partial = path.with_extension(PARTIAL);
        std::fs::write(&partial, text)
            .and_then(|()| std::fs::rename(&partial, &path))
            .map_err(|error| self.failed(&format!("write {name} in"), &error))
    }

    fn failed(&self, what: &str, error: &std::io::Error) -> String {
        format!("cannot {what} {}: {error}", self.folder.display())
    }
}

fn session_named_before_its_answer(written: &str) -> Option<String> {
    let (_, named) = written.split_once("\"session\": \"")?;
    let (session, _) = named.split_once('"')?;
    Some(session.to_owned())
}

fn all_kept(state_dir: &Path) -> anyhow::Result<Vec<(Readings, UnitId)>> {
    let folder = state_dir.join(DIRECTORY);
    if !folder.try_exists()? {
        return Ok(Vec::new());
    }
    let cannot_list = || format!("cannot list {}", folder.display());
    let mut all = Vec::new();
    for entry in std::fs::read_dir(&folder).with_context(cannot_list)? {
        let name = entry.with_context(cannot_list)?.file_name();
        let unit = name
            .to_str()
            .and_then(|name| name.strip_prefix(OF_UNIT)?.parse().ok());
        if let Some(unit) = unit.map(UnitId) {
            all.push((Readings::of_unit(state_dir, unit), unit));
        }
    }
    Ok(all)
}

struct InHand {
    cut_off: Vec<(PathBuf, Held)>,
    grades: Vec<(PathBuf, Held)>,
    answers: Vec<(Kept, Held)>,
}

impl Readings {
    fn in_hand(&self, unit: UnitId) -> anyhow::Result<InHand> {
        let kept = self.kept().map_err(anyhow::Error::msg)?;
        let session_of = |reader: u32| {
            let read = kept.iter().find(|kept| kept.reader == reader)?;
            read.session.clone()
        };
        let cut_off = self.cut_off(unit, &session_of)?;
        let mut grades = Vec::new();
        for grade in self.grades().map_err(anyhow::Error::msg)? {
            let path = self.file(GRADE, grade.reader);
            let sessions = grade
                .session
                .into_iter()
                .chain(session_of(grade.reader))
                .collect();
            if let Some(held) = Held::of_file(&path, sessions, Some(grade.unit.0))? {
                grades.push((path, held));
            }
        }
        let mut answers = Vec::new();
        for kept in kept {
            if kept.result.why_invalid() == Some(FORGOTTEN) {
                continue;
            }
            let path = self.file(READER, kept.reader);
            let sessions = kept.session.clone().into_iter().collect();
            if let Some(held) = Held::of_file(&path, sessions, Some(unit.0))? {
                answers.push((kept, held));
            }
        }
        Ok(InHand {
            cut_off,
            grades,
            answers,
        })
    }

    fn cut_off(
        &self,
        unit: UnitId,
        session_of: &dyn Fn(u32) -> Option<String>,
    ) -> anyhow::Result<Vec<(PathBuf, Held)>> {
        let mut cut_off = Vec::new();
        for starts in [READER, GRADE] {
            for name in self
                .names(starts, PARTIAL_ENDING)
                .map_err(anyhow::Error::msg)?
            {
                let path = self.folder.join(&name);
                let written = match std::fs::read(&path) {
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    read => read.with_context(|| format!("cannot read {}", path.display()))?,
                };
                let session = session_named_before_its_answer(&String::from_utf8_lossy(&written));
                let reader = name
                    .strip_prefix(starts)
                    .and_then(|name| name.strip_suffix(PARTIAL_ENDING)?.parse().ok());
                let its_reader = reader.and_then(session_of);
                let sessions = session.into_iter().chain(its_reader).collect();
                if let Some(held) = Held::of_file(&path, sessions, Some(unit.0))? {
                    cut_off.push((path, held));
                }
            }
        }
        Ok(cut_off)
    }

    fn file(&self, starts: &str, reader: u32) -> PathBuf {
        self.folder.join(format!("{starts}{reader}{ENDING}"))
    }
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let mut held = Vec::new();
    for (readings, unit) in all_kept(state_dir)? {
        let InHand {
            cut_off,
            grades,
            answers,
        } = readings.in_hand(unit)?;
        held.extend(cut_off.into_iter().map(|(_, held)| held));
        held.extend(grades.into_iter().map(|(_, held)| held));
        held.extend(answers.into_iter().map(|(_, held)| held));
    }
    Ok(held)
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    for (readings, unit) in all_kept(state_dir)? {
        let InHand {
            cut_off,
            grades,
            answers,
        } = readings.in_hand(unit)?;
        for (path, _) in cut_off.iter().chain(&grades).filter(|(_, held)| goes(held)) {
            std::fs::remove_file(path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
        for (kept, _) in answers.into_iter().filter(|(_, held)| goes(held)) {
            readings
                .keep(&Kept {
                    session: None,
                    result: Understood::Invalid(FORGOTTEN.to_owned()),
                    answer: None,
                    ..kept
                })
                .map_err(anyhow::Error::msg)?;
        }
    }
    Ok(())
}
