use serde::Deserialize;
use wf::anyhow;

use crate::record::RECORDS_DIR;
use crate::snapshot::{Place, Snapshot, stays_inside, without_end_slash};

pub const SEARCHES: [(&str, &str); 3] = [
    (
        "text",
        "lines that hold this text, each as path:line:text; capitals count",
    ),
    (
        "word",
        "the same, where the text stands as a whole word, such as an identifier",
    ),
    ("path", "tracked files whose path holds this text"),
];

pub fn searches_help() -> String {
    let searches: Vec<String> = SEARCHES
        .iter()
        .map(|(name, finds)| format!("  {name}  {finds}"))
        .collect();
    format!(
        "Searches a claim may cite in `by`, which all leave out the records in {RECORDS_DIR}/:\n{}",
        searches.join("\n")
    )
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Text,
    Word,
    Path,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub by: By,
    #[serde(rename = "for")]
    pub wanted: String,
    #[serde(default)]
    pub within: Vec<String>,
}

impl Search {
    fn places(&self) -> Vec<&str> {
        self.within
            .iter()
            .map(|path| without_end_slash(path))
            .collect()
    }

    pub fn refusal(&self, snapshot: &Snapshot<'_>) -> anyhow::Result<Option<String>> {
        if self.wanted.trim().is_empty() || self.wanted.contains(['\n', '\r', '\0']) {
            return Ok(Some(format!(
                "searches for {:?}: give text that stands on one line",
                self.wanted
            )));
        }
        for path in self.places() {
            let place = if stays_inside(path) {
                snapshot.place(path)?
            } else {
                Place::Nothing
            };
            match place {
                Place::Files => {}
                Place::OnlyRecords => {
                    return Ok(Some(format!(
                        "searches within {path:?}, which holds only records, and a search leaves those out, since they hold what was looked for: cite a record's claim with [[cited]]"
                    )));
                }
                Place::OnlyLinks => {
                    return Ok(Some(format!(
                        "searches within {path:?}, which holds only symbolic links at the commit, and a search follows none, so it would find nothing whatever the repository holds: name the file or folder the link points to"
                    )));
                }
                Place::Nothing => {
                    return Ok(Some(format!(
                        "searches within {path:?}, which is no file or folder at the commit, so it would find nothing whatever the repository holds: name one by its path from the repository's root, or leave `within` out to search everything"
                    )));
                }
            }
        }
        Ok(None)
    }

    pub fn run(&self, snapshot: &Snapshot<'_>) -> anyhow::Result<Vec<String>> {
        match self.by {
            By::Text => snapshot.lines_with(&self.wanted, false, &self.places()),
            By::Word => snapshot.lines_with(&self.wanted, true, &self.places()),
            By::Path => Ok(snapshot
                .paths(&self.places())?
                .into_iter()
                .filter(|path| path.contains(&self.wanted))
                .collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SEARCHES, Search};

    #[test]
    fn every_search_the_help_names_can_be_cited_and_no_other() {
        let cited = |by: &str| toml::from_str::<Search>(&format!("by = {by:?}\nfor = \"x\""));
        for (name, _) in SEARCHES {
            assert!(cited(name).is_ok(), "{name}");
        }
        let refused = cited("shell").unwrap_err().to_string();
        let names = SEARCHES.map(|(name, _)| format!("`{name}`")).join(", ");
        assert!(
            refused.contains(&format!("expected one of {names}")),
            "SEARCHES must name every variant of By: {refused}"
        );
    }
}
