use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::rules::merged::{Changed, Merged};

const NOTE_ENDINGS: [&str; 9] = [
    "", "md", "markdown", "rst", "txt", "adoc", "yml", "yaml", "json",
];
const CHANGELOGS: [&str; 6] = [
    "changelog",
    "changes",
    "history",
    "news",
    "releasenotes",
    "releases",
];
const FOLDERS: [&str; 11] = [
    "changelog",
    "changelogs",
    "changelogunreleased",
    "changenotes",
    "changes",
    "changeset",
    "changesets",
    "chloggen",
    "newsfragments",
    "releasenotes",
    "unreleased",
];
const KINDS_SHOWN: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlsoTouched {
    pub files: String,
    pub count: usize,
    pub of: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseNotes {
    pub place: String,
    pub is_folder: bool,
    pub also_touched: Vec<AlsoTouched>,
}

impl ReleaseNotes {
    pub fn human(&self) -> String {
        let what = match self.is_folder {
            true => "change files in",
            false => "the changelog",
        };
        let kinds: Vec<String> = self
            .also_touched
            .iter()
            .take(KINDS_SHOWN)
            .map(|also| {
                format!(
                    "{} of the {} with {} files",
                    also.count, also.of, also.files
                )
            })
            .collect();
        format!(
            "{what} {}, also touched by {}",
            self.place,
            kinds.join(", ")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    parent: String,
    name: String,
    is_folder: bool,
}

impl Place {
    fn path(&self) -> String {
        format!("{}{}", self.parent, self.name)
    }

    fn shown(&self, parent: &str) -> String {
        let ending = if self.is_folder { "/" } else { "" };
        format!("{parent}{}{ending}", self.name)
    }
}

fn plain(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn ending(name: &str) -> &str {
    name.trim_start_matches('.')
        .rsplit_once('.')
        .map_or("", |(_, ending)| ending)
}

fn holds_change_files(folder: &str) -> bool {
    match folder.strip_suffix(".d") {
        Some(folder) => {
            let folder = plain(folder);
            folder == "news" || FOLDERS.contains(&folder.as_str())
        }
        None => FOLDERS.contains(&plain(folder).as_str()),
    }
}

fn is_a_note(file: &str) -> bool {
    NOTE_ENDINGS.contains(&ending(file).to_lowercase().as_str())
        || file.starts_with(|first: char| first.is_ascii_digit() || first == '+')
}

fn place_of(path: &str) -> Option<Place> {
    let (folders, file) = path
        .rsplit_once('/')
        .map_or(("", path), |(folders, file)| (folders, file));
    let place = |parent: &str, name: &str, is_folder| Place {
        parent: parent.to_owned(),
        name: name.to_owned(),
        is_folder,
    };
    if !is_a_note(file) {
        return None;
    }
    let mut parent = String::new();
    for folder in folders.split('/') {
        if holds_change_files(folder) {
            return Some(place(&parent, folder, true));
        }
        parent = format!("{parent}{folder}/");
    }
    let stem = file.split_once('.').map_or(file, |(stem, _)| stem);
    let parent = path.strip_suffix(file).unwrap_or_default();
    CHANGELOGS
        .contains(&plain(stem).as_str())
        .then(|| place(parent, file, false))
}

fn kind_of(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    match ending(file) {
        "" => file.to_owned(),
        ending => format!(".{}", ending.to_lowercase()),
    }
}

struct Touching {
    places: BTreeSet<Place>,
    kinds: BTreeSet<String>,
}

fn touching(files: &[Changed]) -> Touching {
    let mut touching = Touching {
        places: BTreeSet::new(),
        kinds: BTreeSet::new(),
    };
    for file in files {
        match place_of(&file.path) {
            Some(_) if file.is_deleted() => {}
            Some(place) => {
                touching.places.insert(place);
            }
            None => {
                touching.kinds.insert(kind_of(&file.path));
            }
        }
    }
    touching
}

fn standing_together(
    places: BTreeSet<Place>,
    stands: impl Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<Vec<Vec<Place>>> {
    let mut alone = Vec::new();
    let mut by_name: BTreeMap<(bool, String), Vec<Place>> = BTreeMap::new();
    for place in places {
        if place.parent.is_empty() {
            alone.push(vec![place]);
        } else {
            let same = (place.is_folder, place.name.clone());
            by_name.entry(same).or_default().push(place);
        }
    }
    let mut standing = Vec::new();
    for group in alone.into_iter().chain(by_name.into_values()) {
        let mut any = false;
        for place in &group {
            if stands(&place.path())? {
                any = true;
                break;
            }
        }
        if any {
            standing.push(group);
        }
    }
    Ok(standing)
}

pub fn release_notes(
    merged: &[Merged],
    stands: impl Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<Vec<ReleaseNotes>> {
    let touched: Vec<Touching> = merged
        .iter()
        .filter_map(|merged| merged.files.as_deref())
        .map(touching)
        .collect();
    let places = touched
        .iter()
        .filter(|touching| !touching.kinds.is_empty())
        .flat_map(|touching| touching.places.iter().cloned())
        .collect();
    let mut found = Vec::new();
    for group in standing_together(places, stands)? {
        let mut kinds: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for touching in &touched {
            let also = group.iter().any(|place| touching.places.contains(place));
            for kind in &touching.kinds {
                let (count, of) = kinds.entry(kind).or_default();
                *count += usize::from(also);
                *of += 1;
            }
        }
        let mut also_touched: Vec<AlsoTouched> = kinds
            .into_iter()
            .filter(|(_, (count, _))| *count > 0)
            .map(|(files, (count, of))| AlsoTouched {
                files: files.to_owned(),
                count,
                of,
            })
            .collect();
        also_touched.sort_by_key(|also| (std::cmp::Reverse(also.count), also.of));
        let place = match group.as_slice() {
            [place] => place.shown(&place.parent),
            [place, ..] => place.shown("**/"),
            [] => continue,
        };
        found.push(ReleaseNotes {
            is_folder: group.iter().any(|place| place.is_folder),
            place,
            also_touched,
        });
    }
    found.sort_by_key(|notes| {
        std::cmp::Reverse(notes.also_touched.first().map_or(0, |also| also.count))
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changelog_and_a_folder_of_change_files_are_told_from_code_of_the_same_name() {
        for (path, place) in [
            ("CHANGELOG.md", Some("CHANGELOG.md")),
            ("docs/release-notes.rst", Some("docs/release-notes.rst")),
            (".changeset/wise-lamps-glow.md", Some(".changeset/")),
            ("newsfragments/12.bugfix", Some("newsfragments/")),
            ("Misc/NEWS.d/next/Library/a.rst", Some("Misc/NEWS.d/")),
            ("crates/a/changes/0001-lamp.txt", Some("crates/a/changes/")),
            ("crates/change-notes/src/lib.rs", None),
            ("src/changes.rs", None),
            ("site/news/lamp.md", None),
            ("README.md", None),
        ] {
            let found = place_of(path).map(|place| place.shown(&place.parent));
            assert_eq!(found.as_deref(), place, "{path}");
        }
    }
}
