use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::bench::{Bench, stderr_of, write};
use crate::draw::{Kind, draw};
use crate::exchange::{Exchanged, written_input};
use crate::settings::SETTINGS;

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
    #[serde(skip)]
    pub inputs: BTreeMap<String, String>,
}

pub struct ReadOnce<'a> {
    pub bench: &'a Bench,
    folder: &'a Path,
    read: OnceCell<Result<Library, String>>,
}

impl<'a> ReadOnce<'a> {
    pub fn new(bench: &'a Bench, folder: &'a Path) -> ReadOnce<'a> {
        ReadOnce {
            bench,
            folder,
            read: OnceCell::new(),
        }
    }

    pub fn what_parses(&self) -> Result<&Library, String> {
        self.read
            .get_or_init(|| self.bench.describe_what_parses(self.folder))
            .as_ref()
            .map_err(Clone::clone)
    }

    pub fn whole(&self) -> Result<&Library, String> {
        let library = self.what_parses()?;
        library.parses_whole(self.folder).map(|()| library)
    }
}

impl Library {
    fn parses_whole(&self, folder: &Path) -> Result<(), String> {
        match self.unparsed.first_key_value() {
            None => Ok(()),
            Some((file, why)) => Err(format!(
                "the source of {} could not be read: {file}: {why}",
                folder.display()
            )),
        }
    }

    pub fn function(&self, module: &str, name: &str) -> Result<&Described, String> {
        self.functions
            .iter()
            .find(|function| function.module == module && function.name == name)
            .ok_or_else(|| {
                format!("{module}.py in the library defines no function {name} at its top level")
            })
    }
}

impl Described {
    pub fn drawn_inputs(&self, seed: u64, count: usize) -> Result<Vec<Vec<Exchanged>>, String> {
        let mut seen = BTreeSet::new();
        Ok(draw(&self.takes()?, seed, count)
            .into_iter()
            .filter(|input| seen.insert(written_input(input)))
            .collect())
    }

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
                    format!("its argument {name} has no type: annotate it, such as {name}: str, or give its type in {SETTINGS}")
                })?;
                Kind::of_argument(name, annotation)
            })
            .collect()
    }
}

impl Bench {
    pub fn describe(&self, library: &Path) -> Result<Library, String> {
        let described = self.describe_what_parses(library)?;
        described.parses_whole(library).map(|()| described)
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
            .args(&self.package)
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
        let mut described: Library = serde_json::from_slice(&ran.stdout)
            .map_err(|error| format!("what was read of {}: {error}", library.display()))?;
        self.give_inputs(&mut described)?;
        Ok(described)
    }

    fn give_inputs(&self, library: &mut Library) -> Result<(), String> {
        for (original, inputs) in &self.inputs {
            let mut functions = library.functions.iter_mut();
            let Some(function) = functions.find(|function| function.original() == *original) else {
                if library.unparsed.is_empty() {
                    return Err(format!(
                        "{SETTINGS} gives inputs for {original}, and the library defines no such function at the top level of a module"
                    ));
                }
                continue;
            };
            for (name, given) in inputs {
                let mut arguments = function.arguments.iter_mut();
                let (_, annotation) =
                    arguments.find(|(argument, _)| argument == name).ok_or_else(|| {
                        format!("{SETTINGS} gives inputs for the argument {name} of {original}, which takes no {name} by place")
                    })?;
                *annotation = Some(given.clone());
            }
            function.inputs.clone_from(inputs);
        }
        Ok(())
    }
}
