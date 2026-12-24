use std::collections::BTreeMap;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wf::anyhow::{self, Context};
use wf::clap::{Arg, ArgMatches, value_parser};

use crate::bench::Bench;
use crate::committed::Committed;
use crate::draw::Kind;
use crate::record::file_name;

pub const SETTINGS: &str = "py-to-rs.toml";
pub const LIBRARY: &str = "library";
pub const EXAMPLE: &str = r#"package = "python/kit"
ports = "rust/ports"

[limits]
seconds_for_an_answer = 10
inputs_drawn = 300
rounds = 3
session_minutes = 30

[inputs."kit.sizes:area"]
width = "Annotated[int, Ge(0), Le(1000)]"
"#;

pub type Inputs = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub package: String,
    pub ports: String,
    pub limits: Limits,
    pub inputs: Inputs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub seconds_for_an_answer: NonZeroU64,
    pub inputs_drawn: NonZeroUsize,
    pub rounds: NonZeroUsize,
    pub session_minutes: NonZeroU32,
}

impl Settings {
    pub fn read(written: &str) -> Result<Settings, String> {
        let wrong = |why: String| format!("{SETTINGS}: {why}");
        let settings: Settings =
            toml::from_str(written).map_err(|error| wrong(error.to_string()))?;
        for (field, folder) in [("package", &settings.package), ("ports", &settings.ports)] {
            let mut parts = Path::new(folder).components().peekable();
            if parts.peek().is_none() || !parts.all(|part| matches!(part, Component::Normal(_))) {
                return Err(wrong(format!(
                    "{field} is {folder:?}: write a folder from the repo's root, such as python/kit"
                )));
            }
        }
        for (original, arguments) in &settings.inputs {
            for (name, annotation) in arguments {
                Kind::of_argument(name, annotation)
                    .map_err(|why| wrong(format!("in inputs.{original:?}, {why}")))?;
            }
        }
        Ok(settings)
    }

    pub fn in_tree(tree: &Path) -> anyhow::Result<Settings> {
        let path = tree.join(SETTINGS);
        let written = std::fs::read_to_string(&path).with_context(|| {
            format!(
                "{} says where the library is, and it could not be read. It looks like this:\n\n{EXAMPLE}\n",
                path.display()
            )
        })?;
        Settings::read(&written).map_err(anyhow::Error::msg)
    }

    pub fn committed(committed: &Committed<'_>) -> anyhow::Result<Settings> {
        let written = committed.read(SETTINGS).with_context(|| {
            format!("{SETTINGS} says where the library is. It looks like this:\n\n{EXAMPLE}\n")
        })?;
        Settings::read(&written).map_err(anyhow::Error::msg)
    }

    pub fn imported_from(&self) -> &Path {
        Path::new(&self.package).parent().unwrap_or(Path::new(""))
    }

    pub fn unpack(&self, committed: &Committed<'_>, into: &Path) -> anyhow::Result<PathBuf> {
        committed
            .unpack(&self.package, into)
            .with_context(|| format!("{SETTINGS} says the package is in {}", self.package))?;
        Ok(into.join(self.imported_from()))
    }

    pub fn port_path(&self, original: &str) -> String {
        let file = format!("{}.rs", file_name(original));
        Path::new(&self.ports).join(file).display().to_string()
    }

    pub fn original_of_port(&self, path: &str) -> Option<String> {
        let file = Path::new(path).strip_prefix(&self.ports).ok()?;
        let (module, function) = file.to_str()?.strip_suffix(".rs")?.rsplit_once('.')?;
        Some(format!("{module}:{function}"))
    }

    pub fn bench(&self) -> Bench {
        let name = Path::new(&self.package).file_name();
        Bench {
            answers_within: Duration::from_secs(self.limits.seconds_for_an_answer.get()),
            inputs_drawn: self.limits.inputs_drawn.get(),
            package: name.map(PathBuf::from),
            inputs: self.inputs.clone(),
            ..Bench::default()
        }
    }
}

pub struct Asked {
    pub library: PathBuf,
    pub bench: Bench,
}

pub fn library_arg() -> Arg {
    Arg::new(LIBRARY)
        .long(LIBRARY)
        .value_name("DIR")
        .value_parser(value_parser!(PathBuf))
        .help(format!("The folder the modules are imported from, for a library without {SETTINGS}: every module in it is read, and that file is not. By default {SETTINGS} in this folder says where the library is, which inputs its functions cover and the limits"))
}

impl Asked {
    pub fn by(matches: &ArgMatches, commit: Option<&str>, scratch: &Path) -> anyhow::Result<Asked> {
        let tree = Path::new(".");
        let committed = commit.map(|commit| Committed { tree, commit });
        if let Some(folder) = matches.get_one::<PathBuf>(LIBRARY) {
            let library = match committed {
                None => folder.clone(),
                Some(committed) => {
                    let folder = folder.to_str().context("--library is not UTF-8")?;
                    committed.unpack(folder, scratch)?
                }
            };
            return Ok(Asked {
                library,
                bench: Bench::default(),
            });
        }
        let (settings, library) = match committed {
            None => {
                let settings = Settings::in_tree(tree)?;
                let library = tree.join(settings.imported_from());
                (settings, library)
            }
            Some(committed) => {
                let settings = Settings::committed(&committed)?;
                let library = settings.unpack(&committed, scratch)?;
                (settings, library)
            }
        };
        Ok(Asked {
            library,
            bench: settings.bench(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{EXAMPLE, SETTINGS, Settings};

    const FIELDS: [&str; 7] = [
        "package",
        "ports",
        "seconds_for_an_answer",
        "inputs_drawn",
        "rounds",
        "session_minutes",
        "width",
    ];

    fn without(field: &str) -> String {
        let lines = EXAMPLE.lines().filter(|line| !line.starts_with(field));
        lines.map(|line| format!("{line}\n")).collect()
    }

    #[track_caller]
    fn refused(written: &str, names: &[&str]) {
        let said = Settings::read(written).unwrap_err();
        for name in [&[SETTINGS], names].concat() {
            assert!(said.contains(name), "{name} is not in: {said}");
        }
    }

    #[test]
    fn a_missing_field_and_an_unknown_one_are_errors_that_name_it_and_the_file() {
        assert!(Settings::read(EXAMPLE).is_ok());
        for field in &FIELDS[..6] {
            refused(&without(field), &["missing field", field]);
        }
        let (above, inputs) = EXAMPLE.split_once("[inputs").unwrap();
        refused(above, &["missing field", "inputs"]);
        let (above, _) = EXAMPLE.split_once("[limits]").unwrap();
        refused(
            &format!("{above}[inputs{inputs}"),
            &["missing field", "limits"],
        );
        refused(
            &format!("crate = \"kit\"\n{EXAMPLE}"),
            &["unknown field", "crate"],
        );
        refused(
            &EXAMPLE.replace("rounds = 3", "rounds = 3\ntries = 3"),
            &["unknown field", "tries"],
        );
    }

    #[test]
    fn a_value_that_cannot_be_used_is_an_error_that_names_its_field_and_the_file() {
        for folder in ["", ".", "/python/kit", "../kit", "python/../kit"] {
            let written = EXAMPLE.replace("python/kit", folder);
            refused(&written, &["package is"]);
            let written = EXAMPLE.replace("rust/ports", folder);
            refused(&written, &["ports is"]);
        }
        refused(&EXAMPLE.replace("rounds = 3", "rounds = 0"), &["rounds"]);
        for kind in ["Annotated[int, Ge(9), Le(1)]", "list[int]"] {
            let written = EXAMPLE.replace("Annotated[int, Ge(0), Le(1000)]", kind);
            refused(&written, &["kit.sizes:area", "width", kind]);
        }
    }
}
