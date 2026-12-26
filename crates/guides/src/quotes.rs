use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::checkout::FOLDER;

pub const KEY: &str = "quotes";
const FORM: &str = "quotes = [{ file = \"src/a.rs\", words = \"words that stand there\" }]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub file: String,
    pub words: String,
}

impl Quote {
    pub fn path(&self, folder: &Path) -> PathBuf {
        folder.join(&self.file)
    }

    pub fn stands_in(&self, text: &str) -> bool {
        on_one_line(text).contains(&on_one_line(&self.words))
    }

    pub fn in_words(&self) -> String {
        format!("{:?} in {}", on_one_line(&self.words), self.file)
    }
}

pub fn read(written: toml::Value, faults: &mut Vec<String>) -> Vec<Quote> {
    let quotes: Vec<Quote> = written.try_into().unwrap_or_default();
    if quotes.is_empty() || quotes.iter().any(|quote| quote.words.trim().is_empty()) {
        faults.push(format!(
            "its {KEY} is not a list of files, each with words that stand there: write {FORM}"
        ));
        return Vec::new();
    }
    for quote in &quotes {
        let mut parts = Path::new(&quote.file).components();
        if quote.file.is_empty() || !parts.all(|part| matches!(part, Component::Normal(_))) {
            faults.push(format!(
                "in {KEY}, {:?} is no file below the folder that holds {FOLDER}: write its path relative to that folder",
                quote.file
            ));
        }
    }
    quotes
}

pub fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
