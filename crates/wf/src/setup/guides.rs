use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use instructions::document::{EXTENSION, FOLDER, Named, is_a_guides_file, split_guide};
use repo_checks::ListedFiles;
use serde::{Deserialize, Serialize};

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
    linked: BTreeSet<(String, String)>,
}

fn path_from(file: &str, path: &str) -> Option<String> {
    match path.strip_prefix('/') {
        Some(rooted) => instructions::path_from("", rooted),
        None => instructions::path_from(file, path),
    }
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

    fn exact(&self, file: &str, area: &str) -> Option<&'a str> {
        let path = area.trim_end_matches("/**");
        let lookup = |from| {
            let path = path_from(from, path)?;
            self.counts
                .get_key_value(path.as_str())
                .map(|(&folder, _)| folder)
        };
        lookup(file).or_else(|| lookup(""))
    }

    fn named(&self, area: &str) -> Option<&'a str> {
        self.by_name.get(&area.to_lowercase()).copied().flatten()
    }
}

struct Checkout<'a> {
    top: &'a Path,
    files: &'a ListedFiles,
    folders: Folders<'a>,
    tracked: &'a BTreeSet<PathBuf>,
}

enum Resolved {
    Document(String),
    Guide(String, Vec<Area>),
}

impl Checkout<'_> {
    fn read(&self, path: &str, listed: impl Fn(&str) -> bool) -> Result<String, String> {
        if !listed(path) {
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
        if !relative.to_str().is_some_and(listed) || !real.is_file() {
            return Err(String::from("not a file in the repository"));
        }
        std::fs::read_to_string(real).map_err(|error| error.to_string())
    }

    fn resolve(&self, file: &str, target: &str) -> Result<Resolved, String> {
        let path = if target.starts_with('#') {
            file.to_owned()
        } else {
            instructions::file_linked(target)
                .and_then(|to| path_from(file, &to))
                .ok_or_else(|| String::from("points outside the repository or names no file"))?
        };
        if !areas::markdown(&path) {
            return Err(String::from("a guide needs a Markdown document"));
        }
        if path.contains('#') {
            return Err(String::from(
                "a guide uses # for a heading and cannot name this file",
            ));
        }
        let text = self.read(&path, |name| self.files.contains(name))?;
        let from = if let Some((_, anchor)) = target.split_once('#') {
            let from = format!("{path}#{anchor}");
            Named::read(&from, Path::new(""))?.given_from(&text)?;
            Some(from)
        } else if text.trim().is_empty() {
            return Err(format!("{path} is empty"));
        } else {
            None
        };
        if is_a_guides_file(Path::new(&path))
            && let Some(areas) = Front::read(&text)
        {
            return Ok(Resolved::Guide(path, areas));
        }
        Ok(Resolved::Document(from.unwrap_or(path)))
    }

    fn row(&self, file: &str, row: &Row, found: &mut Found) {
        let mut folders = Vec::new();
        let mut missing = Vec::new();
        let area = row.area();
        if area.is_some_and(areas::Cell::only_names) {
            folders.extend(
                row.explicit_paths()
                    .filter_map(|path| self.folders.exact(file, path)),
            );
        }
        if folders.is_empty()
            && let Some(area) = area
        {
            for path in &area.paths {
                if let Some(folder) = self
                    .folders
                    .exact(file, path)
                    .or_else(|| self.folders.named(path))
                {
                    folders.push(folder);
                } else {
                    missing.push(path);
                }
            }
            folders.extend(
                area.names
                    .iter()
                    .filter_map(|name| self.folders.named(name)),
            );
        }
        let folder_link = area.is_some_and(areas::Cell::has_folder_link);
        let mut links = Vec::new();
        for link in row.links() {
            let target = &link.target;
            if let Some(path) = instructions::file_linked(target) {
                if let Some(folder) = self.folders.exact(file, &path) {
                    folders.push(folder);
                } else if path.ends_with('/') {
                    if row.table {
                        found.leave_out(file, target, String::from("no such tracked folder"));
                    } else if folder_link {
                        missing.push(target);
                    }
                } else if row.table || areas::markdown(&path) {
                    links.push(link);
                }
            } else if row.table || target.starts_with('#') {
                links.push(link);
            }
        }
        let use_fallback = folders.is_empty() && missing.is_empty() && !folder_link;
        if use_fallback {
            folders.extend(
                row.paths()
                    .filter_map(|path| self.folders.exact(file, path)),
            );
            if folders.is_empty()
                && let Some(area) = area
            {
                missing.extend(&area.names);
            }
        }
        for link in links {
            let target = &link.target;
            let label = link
                .path_label()
                .filter(|_| use_fallback)
                .and_then(|path| self.folders.exact(file, path));
            let (folders, missing) = if label.is_some() {
                (label.as_slice(), &[][..])
            } else {
                (folders.as_slice(), missing.as_slice())
            };
            if folders.is_empty() && (missing.is_empty() || !row.table && target.starts_with('#')) {
                continue;
            }
            let document = match self.resolve(file, target) {
                Ok(Resolved::Document(from)) => {
                    for folder in folders {
                        self.propose(file, &from, folder, found);
                    }
                    from
                }
                Ok(Resolved::Guide(path, areas)) => {
                    self.linked_guide(file, &path, &areas, folders, found);
                    path
                }
                Err(why) => {
                    found.leave_out(file, target, why);
                    continue;
                }
            };
            for area in missing {
                found.leave_out(
                    file,
                    &document,
                    format!("{area} needs a path from a person"),
                );
            }
        }
    }

    fn linked_guide(
        &self,
        file: &str,
        path: &str,
        areas: &[Area],
        folders: &[&str],
        found: &mut Found,
    ) {
        let base = guide_folder(Path::new(path));
        let globs: Vec<_> = areas
            .iter()
            .flat_map(|area| &area.paths)
            .filter_map(|pattern| {
                globset::GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .ok()
            })
            .map(|glob| glob.compile_matcher())
            .collect();
        for &folder in folders {
            let covered = self
                .tracked
                .range(PathBuf::from(folder)..)
                .take_while(|file| file.starts_with(folder))
                .all(|file| {
                    file.strip_prefix(base)
                        .is_ok_and(|relative| globs.iter().any(|glob| glob.is_match(relative)))
                });
            if covered {
                found.linked.insert((path.to_owned(), folder.to_owned()));
            } else {
                found.leave_out(
                    file,
                    path,
                    format!("already a guide, but its paths do not cover {folder}"),
                );
            }
        }
    }

    fn propose(&self, file: &str, from: &str, folder: &str, found: &mut Found) {
        let covered = self.folders.counts[folder];
        let pattern = format!("{}/**", globset::escape(folder).replace('\\', "\\\\"));
        if covered > self.tracked.len() / 3 {
            found.leave_out(
                file,
                from,
                format!(
                    "{pattern} is too wide: {covered} of {} tracked files, more than one third",
                    self.tracked.len()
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
            tracked: self.tracked.len(),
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

#[derive(Deserialize)]
struct Area {
    from: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Deserialize)]
struct Front {
    #[serde(rename = "cue")]
    _cue: String,
    #[serde(flatten)]
    area: Area,
    areas: Option<Vec<Area>>,
}

impl Front {
    fn read(text: &str) -> Option<Vec<Area>> {
        let text = text.replace("\r\n", "\n");
        let (front, _) = split_guide(&text)?;
        let front: Self = toml::from_str(front).ok()?;
        Some(front.areas.unwrap_or_else(|| vec![front.area]))
    }
}

fn guide_folder(path: &Path) -> &Path {
    path.parent()
        .and_then(Path::parent)
        .unwrap_or(Path::new(""))
}

#[derive(Default)]
struct Existing(BTreeMap<String, BTreeSet<String>>);

impl Existing {
    fn include(&mut self, path: &Path, text: &str) {
        let Some(areas) = Front::read(text) else {
            return;
        };
        let folder = guide_folder(path);
        for area in areas {
            let Some(from) = area.from else { continue };
            let from = folder.join(from).display().to_string();
            let paths = self.0.entry(from).or_default();
            for pattern in area.paths {
                paths.insert(folder.join(pattern).display().to_string());
            }
        }
    }

    fn contains(&self, guide: &Guide) -> bool {
        self.0
            .get(&guide.from)
            .is_some_and(|paths| paths.contains(&guide.paths[0]))
    }
}

pub fn find(
    top: &Path,
    files: &ListedFiles,
    declined: &BTreeSet<String>,
    private: &[PathBuf],
) -> anyhow::Result<Found> {
    let tree = WorkTree::around(top).context("setup needs a git checkout")?;
    let tracked = tree.tracked()?;
    let checkout = Checkout {
        top,
        files,
        folders: Folders::of(&tracked),
        tracked: &tracked,
    };
    let mut found = Found::default();
    let mut names = BTreeSet::new();
    let mut existing = Existing::default();
    for file in private {
        let Some(name) = file.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        names.insert(name.to_owned());
        if let Ok(text) = std::fs::read_to_string(file) {
            existing.include(&Path::new(FOLDER).join(name), &text);
        }
    }
    let own = files.own();
    for file in own.iter().filter(|file| areas::markdown(file)) {
        let path = Path::new(file);
        let text = checkout.read(file, |name| own.contains(name));
        if is_a_guides_file(path) {
            if let Some(name) = path.file_stem().and_then(|name| name.to_str()) {
                names.insert(name.to_owned());
            }
            if let Ok(text) = text {
                existing.include(path, &text);
            }
            continue;
        }
        let Ok(text) = text else {
            continue;
        };
        let mentions = areas::in_document(&text);
        for row in mentions.rows {
            checkout.row(file, &row, &mut found);
        }
        if !file.contains('#') {
            for word in mentions.first {
                if let Some(folder) = checkout.folders.exact(file, &word) {
                    checkout.propose(file, file, folder, &mut found);
                }
            }
        }
    }
    found.existing = found.linked.len();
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
        if existing.contains(guide) {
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
