use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use instructions::document::{EXTENSION, FOLDER, Named, is_a_guides_file};
use serde::Serialize;

use super::areas::{self, Row};
use super::proposals::as_toml;
use crate::first_look::WorkTree;

#[derive(Debug, Serialize)]
#[serde(tag = "as", rename = "guide")]
pub struct Guide {
    pub number: usize,
    pub file: String,
    pub from: String,
    pub cue: String,
    pub paths: [String; 1],
    pub covered: usize,
    pub tracked: usize,
    pub destination: String,
}

impl Guide {
    pub fn text(&self) -> String {
        format!(
            "+++\ncue = {}\npaths = [{}]\nfrom = {}\n+++\n",
            as_toml(&self.cue),
            as_toml(&self.paths[0]),
            as_toml(&self.from)
        )
    }

    pub fn place(&self) -> String {
        format!("guide {:?} for {:?}", self.from, self.paths[0])
    }
}

#[derive(Debug, Serialize)]
pub struct LeftOut {
    pub file: String,
    pub document: String,
    pub why: String,
}

#[derive(Default)]
pub struct Found {
    pub guides: Vec<Guide>,
    pub left_out: Vec<LeftOut>,
    pub declined: usize,
    pub existing: usize,
}

#[derive(Default)]
struct Folders<'a> {
    counts: BTreeMap<&'a str, usize>,
    by_name: BTreeMap<String, Option<&'a str>>,
}

impl<'a> Folders<'a> {
    fn of(tracked: &'a BTreeSet<PathBuf>) -> Self {
        let mut folders = Self::default();
        for file in tracked {
            for parent in file.ancestors().skip(1) {
                if let Some(path) = parent.to_str().filter(|path| !path.is_empty()) {
                    *folders.counts.entry(path).or_default() += 1;
                }
            }
        }
        for &path in folders.counts.keys() {
            let name = path.rsplit('/').next().unwrap_or(path);
            folders
                .by_name
                .entry(name.to_lowercase())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(path));
        }
        folders
    }

    fn exact(&self, area: &str) -> Option<&'a str> {
        let path = area
            .strip_prefix("./")
            .unwrap_or(area)
            .trim_end_matches("/**")
            .trim_end_matches('/');
        self.counts.get_key_value(path).map(|(&folder, _)| folder)
    }

    fn named(&self, area: &str) -> Option<&'a str> {
        if area.contains('/') {
            return self.exact(area);
        }
        self.by_name.get(&area.to_lowercase()).copied().flatten()
    }

    fn in_row(&self, areas: &[String]) -> Option<&'a str> {
        let explicit = areas
            .iter()
            .flat_map(|area| areas::words(area))
            .filter(|word| word.contains('/'))
            .find_map(|path| self.exact(path));
        explicit.or_else(|| areas.iter().find_map(|area| self.named(area)))
    }
}

struct Checkout<'a> {
    top: &'a Path,
    files: BTreeSet<&'a Path>,
    folders: Folders<'a>,
    tracked: usize,
}

impl Checkout<'_> {
    fn read(&self, path: &str) -> Result<String, String> {
        if !self.files.contains(Path::new(path)) {
            return Err(String::from("no such file in the repository"));
        }
        let real = self
            .top
            .join(path)
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let Ok(relative) = real.strip_prefix(self.top) else {
            return Err(String::from("points outside the repository"));
        };
        if !self.files.contains(relative) || !real.is_file() {
            return Err(String::from("not a file in the repository"));
        }
        std::fs::read_to_string(real).map_err(|error| error.to_string())
    }

    fn resolve(&self, file: &str, target: &str) -> Result<String, String> {
        let path = if target.starts_with('#') {
            file.to_owned()
        } else {
            instructions::file_linked(target)
                .and_then(|to| instructions::path_from(file, &to))
                .ok_or_else(|| String::from("points outside the repository or names no file"))?
        };
        if self.folders.counts.contains_key(path.as_str()) {
            return Ok(path);
        }
        if path.contains('#') {
            return Err(String::from(
                "a guide uses # for a heading and cannot name this file",
            ));
        }
        let text = self.read(&path)?;
        if let Some((_, anchor)) = target.split_once('#') {
            let from = format!("{path}#{anchor}");
            Named::read(&from, Path::new(""))?.given_from(&text)?;
            Ok(from)
        } else if text.trim().is_empty() {
            Err(format!("{path} is empty"))
        } else {
            Ok(path)
        }
    }

    fn row(&self, file: &str, mut row: Row, found: &mut Found) {
        let mut documents = Vec::new();
        for link in row.links {
            match self.resolve(file, &link.target) {
                Ok(path) if self.folders.counts.contains_key(path.as_str()) => {
                    row.areas.insert(0, path)
                }
                Ok(from) => documents.push((from, link.label)),
                Err(why) => found.leave_out(file, &link.target, why),
            }
        }
        for (from, label) in documents {
            let areas = if row.areas.is_empty() {
                if label.is_empty() {
                    continue;
                }
                std::slice::from_ref(&label)
            } else {
                row.areas.as_slice()
            };
            if let Some(folder) = self.folders.in_row(areas) {
                self.propose(file, &from, folder, found);
            } else {
                found.leave_out(
                    file,
                    &from,
                    format!("{} needs a path from a person", areas.join(" ")),
                );
            }
        }
    }

    fn propose(&self, file: &str, from: &str, folder: &str, found: &mut Found) {
        let covered = self.folders.counts[folder];
        let pattern = format!("{}/**", globset::escape(folder).replace('\\', "\\\\"));
        if covered > self.tracked / 3 {
            found.leave_out(
                file,
                from,
                format!(
                    "{pattern} is too wide: {covered} of {} tracked files, more than one third",
                    self.tracked
                ),
            );
            return;
        }
        found.guides.push(Guide {
            number: 0,
            file: file.to_owned(),
            from: from.to_owned(),
            cue: format!("When changing files under {folder}."),
            paths: [pattern],
            covered,
            tracked: self.tracked,
            destination: String::new(),
        });
    }
}

impl Found {
    fn leave_out(&mut self, file: &str, document: &str, why: String) {
        self.left_out.push(LeftOut {
            file: file.to_owned(),
            document: document.to_owned(),
            why,
        });
    }
}

pub fn find(top: &Path, declined: &BTreeSet<String>) -> anyhow::Result<Found> {
    let tree = WorkTree::around(top).context("setup needs a git checkout")?;
    let tracked = tree.tracked()?;
    let others = tree.git(
        &["ls-files", "-z", "--others", "--exclude-standard"],
        None,
        None,
    )?;
    let files = tracked
        .iter()
        .map(PathBuf::as_path)
        .chain(
            others
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty())
                .filter_map(|name| std::str::from_utf8(name).ok())
                .map(Path::new),
        )
        .collect();
    let checkout = Checkout {
        top,
        files,
        folders: Folders::of(&tracked),
        tracked: tracked.len(),
    };
    let mut found = Found::default();
    let mut names = BTreeSet::new();
    let mut existing = BTreeSet::new();
    for path in &checkout.files {
        let Some(file) = path.to_str().filter(|name| areas::markdown(name)) else {
            continue;
        };
        if is_a_guides_file(path) {
            if let Some(name) = path.file_stem().and_then(|name| name.to_str()) {
                names.insert(name.to_owned());
            }
            if path.parent() == Some(Path::new(FOLDER))
                && let Ok(text) = checkout.read(file)
            {
                existing.insert(text);
            }
            continue;
        }
        let Ok(text) = checkout.read(file) else {
            continue;
        };
        let mentions = areas::in_document(file, &text);
        for row in mentions.rows {
            checkout.row(file, row, &mut found);
        }
        if !file.contains('#') {
            for word in mentions.first {
                if let Some(folder) = checkout.folders.exact(&word) {
                    checkout.propose(file, file, folder, &mut found);
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    found.guides.retain_mut(|guide| {
        let place = guide.place();
        if !seen.insert(place.clone()) {
            return false;
        }
        if declined.contains(&place) {
            found.declined += 1;
            return false;
        }
        if existing.contains(&guide.text()) {
            found.existing += 1;
            return false;
        }
        guide.destination = destination(top, guide, &mut names);
        true
    });
    Ok(found)
}

fn destination(top: &Path, guide: &Guide, taken: &mut BTreeSet<String>) -> String {
    let words = guide
        .from
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let mut stem = format!("read-{words}");
    stem.truncate(120);
    let mut name = stem.clone();
    let mut n = 1;
    while !taken.insert(name.clone())
        || top
            .join(FOLDER)
            .join(format!("{name}.{EXTENSION}"))
            .symlink_metadata()
            .is_ok()
    {
        n += 1;
        name = format!("{stem}-{n}");
    }
    format!("{FOLDER}/{name}.{EXTENSION}")
}
