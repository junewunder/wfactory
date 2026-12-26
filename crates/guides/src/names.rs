mod commands;
pub mod history;
mod noted;
mod spans;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use wf::first_look::WorkTree;

use crate::document::Named;
use crate::guide::Guide;
use commands::{Judged, Past, Repo};
use history::{Gone, History};
use spans::{PathNamed, Written};

pub use noted::{Noted, NotedInEach, noted_in};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Text {
    file: String,
    links_from: Vec<String>,
    may_be_about_another_repository: bool,
    text: String,
    judged_from: usize,
    judged_to: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Unsure {
    pub file: String,
    pub name: String,
    pub why: String,
}

#[derive(Debug, Default)]
pub struct Names {
    pub stale: BTreeSet<String>,
    pub unsure: BTreeSet<Unsure>,
    pub history_is_whole: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missing {
    Stale,
    Unsure,
    NotAName,
}

struct Asked<'t> {
    file: &'t str,
    name: String,
    places: Vec<String>,
    is_gone_only_as_a_file: bool,
    missing: Missing,
}

pub fn history_is_whole(tree: &WorkTree) -> anyhow::Result<bool> {
    Ok(History::of(tree)?.is_whole)
}

pub fn of_guides(tree: &WorkTree, guides: &[Guide]) -> anyhow::Result<Vec<Text>> {
    let mut texts = BTreeSet::new();
    for guide in guides {
        let document = guide
            .from
            .as_deref()
            .and_then(|from| Named::read(from, guide.folder()).ok());
        let file = document.as_ref().map_or(guide.file(), Named::path);
        let (text, part) = match &document {
            None => (guide.body.clone(), 0..guide.body.len()),
            Some(document) => {
                let text = std::fs::read_to_string(tree.folder().join(file))
                    .with_context(|| format!("cannot read {}", file.display()))?;
                let part = document.part_of(&text).unwrap_or(0..text.len());
                (text, part)
            }
        };
        let file = file.to_string_lossy().into_owned();
        let mut links_from = vec![folder_of(&file).to_owned()];
        if document.is_none() {
            links_from.push(guide.folder().to_string_lossy().into_owned());
        }
        texts.insert(Text {
            file,
            links_from,
            may_be_about_another_repository: false,
            text,
            judged_from: part.start,
            judged_to: part.end,
        });
    }
    Ok(texts.into_iter().collect())
}

pub fn of_instructions(tree: &WorkTree) -> anyhow::Result<Vec<Text>> {
    let mut texts = Vec::new();
    for file in instructions::list(tree.folder())?.files {
        let bytes = std::fs::read(tree.folder().join(&file.path))
            .with_context(|| format!("cannot read {}", file.path))?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        texts.push(Text {
            links_from: vec![folder_of(&file.path).to_owned()],
            may_be_about_another_repository: true,
            judged_from: 0,
            judged_to: text.len(),
            text,
            file: file.path,
        });
    }
    Ok(texts)
}

pub fn judge(
    tree: &WorkTree,
    files: &[PathBuf],
    texts: &[Text],
    guides: &[Guide],
) -> anyhow::Result<Names> {
    let history = History::of(tree)?;
    let mut names = Names {
        history_is_whole: history.is_whole,
        ..Names::default()
    };
    let extensions: BTreeSet<&str> = files
        .iter()
        .filter_map(|file| file.extension()?.to_str())
        .collect();
    let mut asked = Vec::new();
    let past = Past::default();
    for text in texts {
        let repo = Repo {
            files,
            history: &history,
            past: &past,
            only_what_it_once_had_is_stale: text.may_be_about_another_repository,
        };
        for written in spans::written_in(&text.text, &text.judged()) {
            match written {
                Written::Link(target) => asked.extend(text.links_to(&target)),
                Written::Code(span) => {
                    let words = span.split_whitespace().filter_map(spans::path_named);
                    asked.extend(words.map(|named| text.names(named, &extensions)));
                    for judged in commands::judged(&span, &repo)? {
                        names.take(&text.file, format!("`{span}`"), judged);
                    }
                }
            }
        }
    }
    asked.retain(|it| !it.places.iter().any(|place| history.has(place)));
    let gone = history.gone(
        asked
            .iter()
            .flat_map(|it| it.places.iter().map(String::as_str)),
    )?;
    for asked in asked {
        if let Some(judged) = asked.judged(&gone, files, &history)? {
            names.take(asked.file, asked.name, judged);
        }
    }
    names.stale.extend(quotes_that_left(guides, &history)?);
    Ok(names)
}

impl Names {
    fn take(&mut self, file: &str, name: String, judged: Judged) {
        match judged {
            Judged::Stale(why) => {
                self.stale.insert(format!("{file}: {name}: {why}"));
            }
            Judged::Unsure(why) => {
                self.unsure.insert(Unsure {
                    file: file.to_owned(),
                    name,
                    why,
                });
            }
        }
    }
}

impl Text {
    fn judged(&self) -> Range<usize> {
        self.judged_from..self.judged_to
    }

    fn names(&self, named: PathNamed, extensions: &BTreeSet<&str>) -> Asked<'_> {
        let PathNamed {
            path,
            surely_a_path,
        } = named;
        let could_be_a_file_here = Path::new(&path)
            .extension()
            .and_then(|it| it.to_str())
            .is_some_and(|it| extensions.contains(it));
        let folders = std::iter::successors(Some(folder_of(&self.file)), |folder| {
            (!folder.is_empty()).then(|| folder_of(folder))
        });
        Asked {
            file: &self.file,
            name: format!("`{path}`"),
            places: folders
                .filter_map(|folder| joined(folder, &path))
                .filter(|place| !place.is_empty())
                .collect(),
            is_gone_only_as_a_file: !surely_a_path,
            missing: if surely_a_path || could_be_a_file_here {
                Missing::Unsure
            } else {
                Missing::NotAName
            },
        }
    }

    fn links_to(&self, target: &str) -> Option<Asked<'_>> {
        let path = instructions::file_linked(target)?;
        let from_the_top = [String::new()];
        let folders = if path.starts_with('/') {
            &from_the_top[..]
        } else {
            &self.links_from
        };
        let places: Vec<String> = folders
            .iter()
            .filter_map(|folder| joined(folder, &path))
            .collect();
        let leads_to_the_top = places.iter().any(String::is_empty);
        let missing = if places.is_empty() {
            Missing::Unsure
        } else {
            Missing::Stale
        };
        (!leads_to_the_top).then(|| Asked {
            file: &self.file,
            name: format!("the link to {target}"),
            places,
            is_gone_only_as_a_file: false,
            missing,
        })
    }
}

impl Asked<'_> {
    fn judged(
        &self,
        gone: &BTreeMap<String, Gone>,
        files: &[PathBuf],
        history: &History<'_>,
    ) -> anyhow::Result<Option<Judged>> {
        let held = self
            .places
            .iter()
            .filter_map(|place| Some((place, gone.get(place)?)))
            .find(|(_, gone)| gone.was_a_file || !self.is_gone_only_as_a_file);
        if let Some((place, gone)) = held {
            return Ok(Some(Judged::Stale(history.fate(place, gone)?)));
        }
        Ok(match self.missing {
            Missing::Stale => Some(Judged::Stale(format!(
                "no file {} is here: correct the link, or leave it out",
                self.places.join(" or ")
            ))),
            Missing::Unsure if self.places.is_empty() => Some(Judged::Unsure(String::from(
                "it leads out of the repository",
            ))),
            Missing::Unsure if !self.is_the_end_of_a_path_in(files) => {
                Some(Judged::Unsure(String::from(if history.is_whole {
                    "it is not here, and no commit removed it, or git ignores it now"
                } else {
                    "it is not here, and history was not checked"
                })))
            }
            _ => None,
        })
    }

    fn is_the_end_of_a_path_in(&self, files: &[PathBuf]) -> bool {
        let Some(shortest) = self.places.last() else {
            return false;
        };
        let part = format!("/{shortest}/");
        files
            .iter()
            .any(|file| format!("/{}/", file.display()).contains(&part))
    }
}

fn quotes_that_left(guides: &[Guide], history: &History<'_>) -> anyhow::Result<Vec<String>> {
    let mut left = Vec::new();
    for guide in guides {
        for quote in &guide.quotes {
            let path = quote.path(guide.folder());
            let path = path.to_string_lossy();
            let why = if history.is_a_file(&path) {
                if quote.stands_in(&text_of(history, &path)?) {
                    continue;
                }
                String::from(
                    "the words are not there: read what it says now, and correct the guide",
                )
            } else {
                match history.gone([&*path])?.get(&*path) {
                    Some(gone) => history.fate(&path, gone)?,
                    None => String::from("no such file is here: correct the path"),
                }
            };
            left.push(format!(
                "{}: it quotes {:?} from {path}: {why}",
                guide.file().display(),
                quote.words
            ));
        }
    }
    Ok(left)
}

fn text_of(history: &History<'_>, file: &str) -> anyhow::Result<String> {
    let bytes = history
        .read(file)
        .with_context(|| format!("cannot read {file}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn joined(folder: &str, to: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in to.split('/') {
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
