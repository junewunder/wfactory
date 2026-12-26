mod apps;
mod beside;
mod carried;
pub mod document;
mod files;
mod forbidding;
mod front;
mod links;
mod markdown;
mod named;
mod paths;
mod reading;
mod sentences;

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;

pub use crate::beside::{BesideCode, Session, beside_code, not_loaded};
pub use crate::carried::{Carried, CarriedPart, Opens, carried_by_every_session};
pub use crate::forbidding::{NameKind, asked_for, forbidden};
pub use crate::front::{split as split_front_matter, values_at_any_depth};
pub use crate::links::{file_linked, files_linked_in};
pub use crate::named::{IMPORT_HOPS, imported_by, is_read_by_an_app, path_from};
pub use crate::sentences::{
    CodeBlock, InSentences, Passage, Sentence, Worded, in_sentences, passages,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
pub enum App {
    #[strum(to_string = "Claude Code")]
    ClaudeCode,
    Codex,
    Cursor,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "moment", rename_all = "snake_case")]
pub enum When {
    EverySession,
    WorkingInFolder { folder: String },
    StartedInFolder { folder: String },
    ForPaths { paths: Vec<String> },
    ModelPicksIt,
    AskedForByName,
    NotRead { why: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Description,
    NameAndPath,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reading {
    pub app: App,
    pub when: When,
    pub part: Part,
    pub words: usize,
    pub read_as: String,
    pub imported_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct File {
    pub path: String,
    pub words: usize,
    pub readings: Vec<Reading>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EverySession {
    pub app: App,
    pub words: usize,
    pub files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Copies {
    pub words: usize,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct NotCounted {
    pub path: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    pub top: String,
    pub every_session: Vec<EverySession>,
    pub files: Vec<File>,
    pub copies: Vec<Copies>,
    pub not_counted: Vec<NotCounted>,
}

pub fn list(folder: &Path) -> anyhow::Result<Listing> {
    let files = files::Files::of(folder)?;
    let found = reading::read(&files);
    let every_session = apps::APPS
        .iter()
        .map(|rules| {
            let carried: Vec<(&str, &Reading)> = found
                .files
                .iter()
                .flat_map(|file| file.readings.iter().map(|it| (file.path.as_str(), it)))
                .filter(|(_, it)| it.app == rules.app && it.when == When::EverySession)
                .collect();
            let mut paths: Vec<&str> = carried.iter().map(|(path, _)| *path).collect();
            paths.dedup();
            EverySession {
                app: rules.app,
                words: carried.iter().map(|(_, it)| it.words).sum(),
                files: paths.len(),
            }
        })
        .collect();
    Ok(Listing {
        top: files.top().display().to_string(),
        every_session,
        copies: copies(&found),
        files: found.files,
        not_counted: found.not_counted,
    })
}

fn copies(found: &reading::Found) -> Vec<Copies> {
    let mut by_text: BTreeMap<&str, Vec<&File>> = BTreeMap::new();
    for file in &found.files {
        if let Some(text) = found.texts.get(&file.path)
            && file.words > 0
        {
            by_text.entry(text).or_default().push(file);
        }
    }
    let mut copies: Vec<Copies> = by_text
        .into_values()
        .filter(|files| files.len() > 1)
        .map(|files| Copies {
            words: files[0].words,
            paths: files.iter().map(|file| file.path.clone()).collect(),
        })
        .collect();
    copies.sort_by(|a, b| a.paths.cmp(&b.paths));
    copies
}
