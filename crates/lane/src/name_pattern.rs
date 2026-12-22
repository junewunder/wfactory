use std::collections::BTreeSet;
use std::io::BufRead;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct NamePattern(Arc<regex::Regex>);

#[derive(Debug, thiserror::Error)]
#[error(
    "the pattern {pattern:?} does not parse: {why}. Give a regular expression matched against each line of the output, whose first group, or else whole match, is one name"
)]
pub struct BadNamePattern {
    pub(crate) pattern: String,
    pub(crate) why: String,
}

impl PartialEq for NamePattern {
    fn eq(&self, other: &NamePattern) -> bool {
        self.pattern() == other.pattern()
    }
}

impl Eq for NamePattern {}

impl TryFrom<String> for NamePattern {
    type Error = BadNamePattern;

    fn try_from(pattern: String) -> Result<NamePattern, BadNamePattern> {
        match regex::Regex::new(&pattern) {
            Ok(regex) => Ok(NamePattern(Arc::new(regex))),
            Err(error) => Err(BadNamePattern {
                pattern,
                why: error.to_string(),
            }),
        }
    }
}

impl From<NamePattern> for String {
    fn from(pattern: NamePattern) -> String {
        pattern.pattern().to_owned()
    }
}

impl NamePattern {
    pub fn pattern(&self) -> &str {
        self.0.as_str()
    }

    pub fn named_in(&self, output: impl BufRead) -> std::io::Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        for line in output.split(b'\n') {
            let line = line?;
            let line = String::from_utf8_lossy(&line);
            for found in self.0.captures_iter(line.trim_end_matches('\r')) {
                if let Some(name) = found.get(1).or_else(|| found.get(0)) {
                    names.insert(name.as_str().to_owned());
                }
            }
        }
        Ok(names)
    }
}
