use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::source::{Place, finds_the_checkout};
use super::{Unread, told};

const SCRIPTS: [&str; 3] = ["bash", "py", "sh"];
const COMPILED: &str = "rs";
const PYTHON: &str = "py";
const PYTHON_FOLDER: &str = "__init__";
const LISTS_FILES: [&str; 12] = [
    "fd",
    "find",
    "glob",
    "iglob",
    "iterdir",
    "listdir",
    "ls",
    "ls-files",
    "rglob",
    "run-parts",
    "scandir",
    "walk",
];
const PART_OF_A_NAME: [char; 10] = ['_', '-', '.', '{', '}', '$', '*', '?', '[', ']'];
const FILLED_IN_LATER: [char; 7] = ['{', '}', '$', '*', '?', '[', ']'];

type WayOut = String;

#[derive(Default)]
pub struct Scripts {
    by_package: BTreeMap<PathBuf, Result<WayOut, Unread>>,
    by_name: BTreeMap<String, BTreeMap<PathBuf, WayOut>>,
}

impl Scripts {
    pub fn that_lead_out<'a>(
        root: &Path,
        packages: impl IntoIterator<Item = &'a Path>,
        files: &[PathBuf],
    ) -> Scripts {
        let mut scripts = Scripts::default();
        for package in packages.into_iter().collect::<BTreeSet<_>>() {
            match leading_out(root, package, files) {
                Ok(leading) => {
                    let first = leading.values().next().cloned();
                    let first = first.map(|way_out| (package.to_path_buf(), Ok(way_out)));
                    scripts.by_package.extend(first);
                    for (name, way_out) in names_of(package, &leading) {
                        let packages = scripts.by_name.entry(name).or_default();
                        packages.entry(package.to_path_buf()).or_insert(way_out);
                    }
                }
                Err(unread) => {
                    scripts
                        .by_package
                        .insert(package.to_path_buf(), Err(unread));
                }
            }
        }
        scripts
    }

    pub fn in_package(&self, package: &Path) -> Result<Option<&WayOut>, Unread> {
        let held = self.by_package.get(package).map(Result::as_ref);
        held.transpose().map_err(Clone::clone)
    }

    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }

    pub fn named_in(&self, text: &str) -> BTreeMap<&Path, &WayOut> {
        let mut named = BTreeMap::new();
        for name in names_in(text, &self.by_name) {
            for (package, way_out) in &self.by_name[name] {
                named.entry(package.as_path()).or_insert(way_out);
            }
        }
        named
    }
}

fn leading_out(
    root: &Path,
    package: &Path,
    files: &[PathBuf],
) -> Result<BTreeMap<PathBuf, WayOut>, Unread> {
    let place = Place::of(root, package);
    let within: Vec<&PathBuf> = files
        .iter()
        .filter(|file| file.starts_with(package) && file.is_file())
        .filter(|file| file.extension().is_none_or(|of| of != COMPILED))
        .collect();
    let mut leading = BTreeMap::new();
    let mut scripts = BTreeSet::new();
    for file in &within {
        if !is_script(file) {
            continue;
        }
        scripts.insert(*file);
        if let Some(way_out) = way_out_in(root, &place, file, &read(file)?) {
            leading.insert((*file).clone(), way_out);
        }
    }
    if leading.is_empty() {
        return Ok(leading);
    }
    let mut others = Vec::new();
    for file in within {
        if !leading.contains_key(file) {
            others.push((file, read(file)?));
        }
    }
    loop {
        let names = names_of(package, &leading);
        let any = leading.values().next().cloned().unwrap_or_default();
        let (more, rest): (Vec<_>, Vec<_>) = others
            .into_iter()
            .map(|(file, text)| {
                let named = names_in(&text, &names).next();
                let way_out = named.map(|name| names[name].clone());
                let lists = || scripts.contains(file) && lists_files(&text);
                let way_out = way_out.or_else(|| lists().then(|| any.clone()));
                (file, text, way_out)
            })
            .partition(|(.., way_out)| way_out.is_some());
        if more.is_empty() {
            return Ok(leading);
        }
        let found = more.into_iter().filter_map(|(file, _, way_out)| {
            let path = file.strip_prefix(root).unwrap_or(file).display();
            Some((file.clone(), format!("{path} leads to {}", way_out?)))
        });
        leading.extend(found);
        others = rest
            .into_iter()
            .map(|(file, text, _)| (file, text))
            .collect();
    }
}

fn way_out_in(root: &Path, place: &Place, script: &Path, text: &str) -> Option<WayOut> {
    text.lines().enumerate().find_map(|(at, line)| {
        let named = place
            .left_by(line, true)
            .or_else(|| finds_the_checkout(line).map(String::from))?;
        Some(told(root, script, at + 1, &format!("names {named}")))
    })
}

fn is_script(path: &Path) -> bool {
    match path.extension() {
        Some(extension) => SCRIPTS.iter().any(|script| extension == *script),
        None => std::fs::read(path).is_ok_and(|contents| contents.starts_with(b"#!")),
    }
}

fn read(path: &Path) -> Result<String, Unread> {
    let contents = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(String::from_utf8_lossy(&contents).into_owned())
}

fn names_of(package: &Path, leading: &BTreeMap<PathBuf, WayOut>) -> BTreeMap<String, WayOut> {
    let mut names = BTreeMap::new();
    for (file, way_out) in leading {
        let within = file.strip_prefix(package).unwrap_or(file);
        let is_python = within.extension().is_some_and(|of| of == PYTHON);
        let module = within.file_stem().filter(|_| is_python);
        let module = module.filter(|stem| *stem != PYTHON_FOLDER);
        for name in within.iter().chain(module) {
            names
                .entry(name.to_string_lossy().into_owned())
                .or_insert_with(|| way_out.clone());
        }
    }
    names
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !PART_OF_A_NAME.contains(&c))
        .map(|word| word.trim_end_matches('.'))
        .filter(|word| !word.is_empty())
}

fn names_in<'a, T>(text: &str, known: &'a BTreeMap<String, T>) -> impl Iterator<Item = &'a str> {
    let mut named = BTreeSet::new();
    if !known.is_empty() {
        for word in words(text) {
            for part in std::iter::once(word).chain(word.split('.')) {
                named.extend(known.get_key_value(part).map(|(name, _)| name.as_str()));
            }
            if let Some((start, end)) = ends_of_a_name_filled_in_later(word) {
                let names = known.keys().map(String::as_str);
                named.extend(names.filter(|name| {
                    let is_fixed_enough = match name.rsplit_once('.') {
                        Some((stem, _)) => start.starts_with(stem) || end.contains('.'),
                        None => true,
                    };
                    is_fixed_enough
                        && name.len() >= start.len() + end.len()
                        && name.starts_with(start)
                        && name.ends_with(end)
                }));
            }
        }
    }
    named.into_iter()
}

fn ends_of_a_name_filled_in_later(word: &str) -> Option<(&str, &str)> {
    if word.starts_with('.') {
        return Some(("", word));
    }
    let start = &word[..word.find(FILLED_IN_LATER)?];
    let after = word.rfind(FILLED_IN_LATER)?;
    let is_a_variable = word[after..].starts_with('$');
    let end = word[after + 1..]
        .trim_start_matches(|c: char| is_a_variable && (c.is_alphanumeric() || c == '_'));
    (!start.is_empty() || !end.is_empty()).then_some((start, end))
}

pub fn lists_files(text: &str) -> bool {
    words(text)
        .any(|word| word.contains('*') || word.split('.').any(|part| LISTS_FILES.contains(&part)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_whole_in_a_command_and_with_a_part_that_is_filled_in_later() {
        let known: BTreeMap<String, ()> = ["leads.sh", "steps", "tool"]
            .map(|name| (name.to_owned(), ()))
            .into();
        let named = |text: &str| names_in(text, &known).collect::<Vec<_>>();
        for text in [
            "leads.sh",
            "tests/leads.sh",
            "sh \"$here/leads.sh\" --all",
            "run leads.sh.",
            "{name}.sh",
            "$name.sh",
            "${name}.sh",
            "*.sh",
            "leads.{}",
            "leads$ending",
            ".sh",
        ] {
            assert_eq!(named(text), ["leads.sh"], "{text}");
        }
        assert_eq!(named("import steps.leads"), ["steps"]);
        assert_eq!(named("steps/tool"), ["steps", "tool"]);
        for text in [
            "misleads.sh",
            "leads.shell",
            "{name}.txt",
            "l{}.",
            "{}",
            "$name",
            "*",
        ] {
            assert!(named(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_script_that_may_start_what_it_finds_lists_files() {
        for text in [
            "for step in *; do sh \"$step\"; done",
            "find . -type f",
            "ls | sh",
            "os.listdir('.')",
            "Path('.').glob('x')",
        ] {
            assert!(lists_files(text), "{text}");
        }
        assert!(!lists_files("#!/bin/sh\nexec false # finds nothing\n"));
    }
}
