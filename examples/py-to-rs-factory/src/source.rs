use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::bench::{Bench, stderr_of, write};
use crate::draw::Kind;

const DESCRIBE: &str = include_str!("../drivers/describe.py");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Library {
    pub python: String,
    pub unicode: String,
    pub files: BTreeMap<String, String>,
    pub unparsed: BTreeMap<String, String>,
    pub functions: Vec<Described>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Described {
    pub module: String,
    pub name: String,
    pub source: String,
    pub files: BTreeMap<String, String>,
    arguments: Vec<(String, Option<String>)>,
    not_by_place: Vec<String>,
}

impl Described {
    pub fn original(&self) -> String {
        format!("{}:{}", self.module, self.name)
    }

    pub fn is_public(&self) -> bool {
        !self
            .module
            .split('.')
            .chain([self.name.as_str()])
            .any(|name| name.starts_with('_'))
    }

    pub fn takes(&self) -> Result<Vec<Kind>, String> {
        if let Some(name) = self.not_by_place.first() {
            return Err(format!(
                "its argument {name} is not given by place, and a port takes every argument by place"
            ));
        }
        if self.arguments.is_empty() {
            return Err(String::from(
                "it takes no argument, so no input can be drawn",
            ));
        }
        self.arguments
            .iter()
            .map(|(name, annotation)| {
                let annotation = annotation.as_deref().ok_or_else(|| {
                    format!("its argument {name} has no type: annotate it, such as {name}: str")
                })?;
                Kind::annotated(annotation).ok_or_else(|| {
                    format!("its argument {name} is {annotation}, and only str, int, float and bool, each perhaps with | None, can be drawn")
                })
            })
            .collect()
    }
}

impl Bench {
    pub fn describe(&self, library: &Path) -> Result<Library, String> {
        let described = self.describe_what_parses(library)?;
        match described.unparsed.first_key_value() {
            None => Ok(described),
            Some((file, why)) => Err(format!(
                "the source of {} could not be read: {file}: {why}",
                library.display()
            )),
        }
    }

    pub fn describe_what_parses(&self, library: &Path) -> Result<Library, String> {
        let library = library
            .canonicalize()
            .map_err(|error| format!("{}: {error}", library.display()))?;
        let scratch = self.scratch()?;
        write(&scratch.path().join("describe.py"), DESCRIBE.as_bytes())?;
        let ran = Command::new(&self.python)
            .args(["-I", "-B", "describe.py"])
            .arg(&library)
            .current_dir(scratch.path())
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{}: {error}", self.python.display()))?;
        if !ran.status.success() {
            return Err(format!(
                "the source of {} could not be read ({}): {}",
                library.display(),
                ran.status,
                stderr_of(&ran)
            ));
        }
        serde_json::from_slice(&ran.stdout)
            .map_err(|error| format!("what was read of {}: {error}", library.display()))
    }
}
