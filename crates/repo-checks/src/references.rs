use std::collections::BTreeSet;
use std::path::Path;

use crate::arguments::{self, Arguments, Takes};
use crate::commands::{self, Call, Known, Where};
use crate::files::Files;
use crate::judge::Index;
use crate::sources::{self, Found, Runner};
use crate::{Named, paths};

pub struct References {
    files: Files,
    tracked: Vec<String>,
    found: Found,
    cargo: Option<BTreeSet<String>>,
}

struct IncludingMissing<'a>(Index<'a>);

impl Known for IncludingMissing<'_> {
    fn has(&self, call: &Call) -> bool {
        call.runner != Runner::Cargo || self.0.has(call)
    }

    fn takes_arguments(&self, call: &Call) -> bool {
        !self.0.has(call) || self.0.takes_arguments(call)
    }
}

impl References {
    pub fn of(folder: &Path) -> anyhow::Result<Self> {
        let files = Files::of(folder, &Named::default())?;
        let tracked = crate::git::answer(files.top(), &["ls-files", "--cached", "-z"])?;
        let tracked = String::from_utf8_lossy(&tracked)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect();
        let found = sources::read(&files);
        let cargo = cargo_packages(&files);
        Ok(References {
            files,
            tracked,
            found,
            cargo,
        })
    }

    pub fn tracked(&self) -> impl Iterator<Item = &str> {
        self.tracked.iter().map(String::as_str)
    }

    pub fn verify(&self, words: &[String]) -> Option<Vec<String>> {
        if words.iter().any(|word| {
            word.contains([
                '$', '`', '|', '&', ';', '<', '>', '(', ')', '\n', '*', '?', '[', '{',
            ])
        }) {
            return None;
        }
        let known = IncludingMissing(Index::of(&self.found.entries));
        let reading = commands::read_words(words, Some(paths::TOP), &known);
        let [ran] = reading.ran.as_slice() else {
            return None;
        };
        let (program, rest) = ran.words.split_first()?;
        if program == "cargo" {
            let given = Arguments::of(program, rest);
            let mut named = ["-p", "--package", "--exclude"]
                .into_iter()
                .flat_map(|flag| given.options.every_value(flag))
                .peekable();
            if named.peek().is_some() {
                let cargo = self.cargo.as_ref()?;
                return Some(
                    named
                        .filter(|name| !cargo.contains(*name))
                        .map(|name| format!("no Cargo package {name:?} in the checkout"))
                        .collect(),
                );
            }
        }
        if reading.calls.is_empty() {
            let file = script_file(program, rest)?;
            let path = paths::joined(ran.directory.as_deref()?, file)?;
            if self.files.top().join(&path).is_file() {
                self.files.real(&path)?;
                return Some(Vec::new());
            }
            return Some(vec![format!("no script file {file:?} in the checkout")]);
        }
        let mut findings = Vec::new();
        for mut call in reading.calls {
            match &call.at {
                Where::Package(name) => {
                    if name.starts_with(['!', '^']) || name.contains("...") {
                        return None;
                    }
                    let Some(directory) = self.directory_of_package(name, program) else {
                        if self
                            .found
                            .not_read
                            .iter()
                            .any(|item| paths::file_name(&item.file) == "package.json")
                        {
                            return None;
                        }
                        findings.push(format!("no package {name:?} in the checkout"));
                        continue;
                    };
                    call.at = Where::Here(directory.to_owned());
                }
                Where::Upward(directory) if call.runner == Runner::Package => {
                    call.at = Where::Here(directory.clone());
                }
                Where::Upward(directory) if !self.files.top().join(directory).is_dir() => {
                    findings.push(format!("no folder {directory:?} in the checkout"));
                    continue;
                }
                Where::Everywhere => return None,
                _ => {}
            }
            if !known.0.has(&call) {
                findings.push(self.missing(&call)?);
            }
        }
        Some(findings)
    }

    fn directory_of_package(&self, name: &str, program: &str) -> Option<&str> {
        let packages = &self.found.packages;
        if let Some((path, _)) = packages.iter().find(|(_, package)| *package == name) {
            return Some(path);
        }
        let path = name
            .strip_prefix("./")
            .or_else(|| (program == "npm").then_some(name))?;
        packages.get_key_value(path).map(|(path, _)| path.as_str())
    }

    fn missing(&self, call: &Call) -> Option<String> {
        let name = call.name.as_deref()?;
        let kind = match call.runner {
            Runner::Package => "package script",
            Runner::Just => "just recipe",
            Runner::Make => "make target",
            _ => return None,
        };
        let files = call.runner.file_names();
        let file = match &call.at {
            Where::Here(directory) | Where::Upward(directory) => {
                let mut candidates = files.iter().map(|name| paths::inside(directory, name));
                let Some(file) = candidates.find(|path| self.files.has(path)) else {
                    return Some(format!(
                        "no {kind} {name:?} in {:?}",
                        paths::shown(directory)
                    ));
                };
                file
            }
            Where::File(path) if !self.files.has(path) => {
                return Some(format!("no file {path:?} in the checkout"));
            }
            Where::File(path) if files.contains(&paths::file_name(path)) => path.clone(),
            _ => return None,
        };
        if self.found.not_read.iter().any(|item| item.file == file) {
            return None;
        }
        let likely = self
            .found
            .entries
            .iter()
            .filter(|entry| entry.file == file)
            .map(|entry| &entry.declared.name)
            .filter(|candidate| candidate.starts_with(name) || name.starts_with(candidate.as_str()))
            .min_by_key(|candidate| candidate.len().abs_diff(name.len()));
        let mut message = format!("no {kind} {name:?} in {file:?}");
        if let Some(likely) = likely {
            message.push_str(&format!(". Did you mean {likely:?}?"));
        }
        Some(message)
    }
}

fn cargo_packages(files: &Files) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for file in files
        .names()
        .filter(|file| paths::file_name(file) == "Cargo.toml")
    {
        let text = files.text(file).ok()??;
        let manifest = sources::toml_table(&text).ok()?;
        if let Some(package) = manifest.get("package") {
            names.insert(package.get("name")?.as_str()?.to_owned());
        }
    }
    Some(names)
}

fn script_file<'a>(program: &'a str, rest: &'a [String]) -> Option<&'a str> {
    if program.contains('/') && !program.starts_with('/') {
        return Some(program);
    }
    let name = paths::file_name(program);
    let (options, after) = arguments::leading(rest, Takes::by(name));
    if commands::SHELLS.contains(&name) {
        if options.has(&["-c", "-s"]) {
            return None;
        }
    } else if commands::PYTHONS.contains(&name) {
        if options.has(&["-c", "-m"]) {
            return None;
        }
    } else if !commands::RUN_A_FILE.contains(&name)
        || options.has(&["-e", "--eval", "-p", "--print"])
    {
        return None;
    }
    let file = match (name, after) {
        ("deno" | "bun", [run, file, ..]) if run == "run" => file,
        ("deno" | "bun", _) => return None,
        _ => after.first()?,
    };
    (file != "-" && !file.contains("://")).then_some(file)
}
