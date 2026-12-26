use std::collections::{BTreeMap, BTreeSet};

use globset::{GlobBuilder, GlobMatcher};
use serde_json::Value;

use crate::{Files, Package, ROOT, Reads, Workspace, directory_of, directory_shown, name_of};

pub(crate) const MANIFEST: &str = "package.json";
const PNPM: &str = "pnpm-workspace.yaml";
const PNPM_PACKAGES: &str = "packages:";
const INSTALLED: &str = "node_modules";
const DEPENDENCIES: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];
const TO_A_FOLDER: [&str; 4] = ["file:", "link:", "portal:", "workspace:"];
const TO_ANOTHER_NAME: [&str; 2] = ["workspace:", "npm:"];

pub(crate) fn reads(path: &str) -> Reads {
    let is_installed = path.split('/').any(|part| part == INSTALLED);
    if path == PNPM || (name_of(path) == MANIFEST && !is_installed) {
        Reads::ItsText
    } else {
        Reads::Nothing
    }
}

struct Pattern {
    leaves_out: bool,
    glob: GlobMatcher,
}

impl Pattern {
    fn below(directory: &str, written: &str) -> Result<Pattern, String> {
        let (leaves_out, path) = match written.strip_prefix('!') {
            Some(path) => (true, path),
            None => (false, written),
        };
        let path = path.trim_start_matches("./").trim_end_matches('/');
        let glob = match directory {
            ROOT => path.to_owned(),
            directory => format!("{}/{path}", globset::escape(directory)),
        };
        let glob = GlobBuilder::new(&glob)
            .literal_separator(true)
            .build()
            .map_err(|error| {
                format!("the workspace pattern {written:?} does not parse: {error}")
            })?;
        Ok(Pattern {
            leaves_out,
            glob: glob.compile_matcher(),
        })
    }
}

fn unquoted(item: &str) -> String {
    let item = item.trim();
    ['"', '\'']
        .iter()
        .find_map(|quote| item.strip_prefix(*quote)?.split_once(*quote))
        .map_or_else(
            || item.split(" #").next().unwrap_or(item).trim().to_owned(),
            |(inside, _)| inside.to_owned(),
        )
}

fn in_pnpms_file(text: &str) -> Result<Option<Vec<String>>, String> {
    let mut lines = text
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'));
    let Some(after) = lines.find_map(|line| line.strip_prefix(PNPM_PACKAGES)) else {
        return Ok(None);
    };
    let unread = |line: &str| format!("the packages in {PNPM} do not read at {line:?}");
    let after = after.split(" #").next().unwrap_or_default().trim();
    if !after.is_empty() {
        let listed = after
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .ok_or_else(|| unread(after))?;
        let items = listed.split(',').filter(|item| !item.trim().is_empty());
        return Ok(Some(items.map(unquoted).collect()));
    }
    let mut patterns = Vec::new();
    for line in lines {
        match line.trim_start().strip_prefix("- ") {
            Some(item) => patterns.push(unquoted(item)),
            None if !line.starts_with(char::is_whitespace) => break,
            None => return Err(unread(line)),
        }
    }
    Ok(Some(patterns))
}

fn in_a_manifest(manifest: &Value) -> Option<Vec<String>> {
    let named = &manifest["workspaces"];
    let listed = named.as_array().or_else(|| named["packages"].as_array())?;
    Some(
        listed
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
    )
}

fn matching(
    directory: &str,
    written: &[String],
    manifests: &Manifests<'_>,
) -> Result<Vec<String>, String> {
    let patterns: Vec<Pattern> = written
        .iter()
        .map(|written| Pattern::below(directory, written))
        .collect::<Result<_, _>>()?;
    Ok(manifests
        .0
        .keys()
        .filter(|found| {
            patterns
                .iter()
                .rfind(|pattern| pattern.glob.is_match(found))
                .is_some_and(|pattern| !pattern.leaves_out)
        })
        .map(|found| (*found).to_owned())
        .collect())
}

struct Manifests<'a>(BTreeMap<&'a str, Result<Value, String>>);

impl<'a> Manifests<'a> {
    fn read(files: Files<'a>) -> Manifests<'a> {
        let read = |path: &str| {
            serde_json::from_str(files.text(path)?.trim_start_matches('\u{feff}'))
                .map_err(|error| format!("{path} does not read: {error}"))
        };
        Manifests(
            files
                .manifests(Workspace::JavaScript)
                .map(|path| (directory_of(path), read(path)))
                .collect(),
        )
    }

    fn of(&self, directory: &str) -> Result<&Value, String> {
        match self.0.get(directory) {
            Some(read) => read.as_ref().map_err(Clone::clone),
            None => Err(format!("{directory} has no {MANIFEST}")),
        }
    }
}

pub(crate) fn packages(files: Files<'_>) -> Result<Vec<Package>, String> {
    let manifests = Manifests::read(files);
    let by_pnpm = match files.hold(PNPM) {
        true => in_pnpms_file(&files.text(PNPM)?)?,
        false => None,
    };
    let top = match by_pnpm {
        Some(patterns) => Some(patterns),
        None => in_a_manifest(manifests.of(ROOT)?),
    }
    .ok_or_else(|| {
        format!("neither {PNPM} nor the {MANIFEST} at the top names the packages of a workspace")
    })?;
    let mut members: BTreeMap<String, &Value> = BTreeMap::new();
    let mut to_look_in = vec![(ROOT.to_owned(), top)];
    while let Some((directory, patterns)) = to_look_in.pop() {
        for found in matching(&directory, &patterns, &manifests)? {
            if found == ROOT || members.contains_key(&found) {
                continue;
            }
            let manifest = manifests.of(&found)?;
            members.insert(found.clone(), manifest);
            to_look_in.extend(in_a_manifest(manifest).map(|nested| (found, nested)));
        }
    }
    let mut by_name: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (directory, manifest) in &members {
        if let Some(name) = manifest["name"].as_str() {
            by_name.entry(name).or_default().push(directory);
        }
    }
    Ok(members
        .iter()
        .map(|(directory, manifest)| Package {
            depends_on: depends_on(directory, manifest, &by_name),
            ..Package::in_directory(name_or_directory(manifest, directory), directory)
        })
        .collect())
}

fn depends_on(
    directory: &str,
    manifest: &Value,
    by_name: &BTreeMap<&str, Vec<&str>>,
) -> BTreeSet<String> {
    let of_name = |name: &str| {
        let directories = by_name.get(name).into_iter().flatten();
        directories.map(|directory| (*directory).to_owned())
    };
    DEPENDENCIES
        .iter()
        .filter_map(|kind| manifest[*kind].as_object())
        .flatten()
        .flat_map(|(name, asked)| {
            let asked = asked.as_str().unwrap_or_default();
            of_name(name)
                .chain(another_name(asked).into_iter().flat_map(of_name))
                .chain(folder(directory, asked))
        })
        .collect()
}

fn another_name(asked: &str) -> Option<&str> {
    let named = TO_ANOTHER_NAME
        .iter()
        .find_map(|protocol| asked.strip_prefix(protocol))?;
    match named.rfind('@') {
        Some(0) | None => Some(named),
        Some(at) => Some(&named[..at]),
    }
}

fn folder(from: &str, asked: &str) -> Option<String> {
    let path = TO_A_FOLDER
        .iter()
        .find_map(|protocol| asked.strip_prefix(protocol))
        .unwrap_or(asked);
    if !path.starts_with('.') {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn name_or_directory(manifest: &Value, directory: &str) -> String {
    match manifest["name"].as_str() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => directory_shown(directory),
    }
}

pub(crate) fn name_in(manifest: &str, directory: &str) -> String {
    let manifest = serde_json::from_str(manifest).unwrap_or(Value::Null);
    name_or_directory(&manifest, directory)
}
