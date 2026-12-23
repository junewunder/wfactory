use std::fmt::{Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Slug(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is no slug: write lowercase letters and digits, with one dash between words, such as empty-file"
)]
pub struct BadSlug(String);

impl Display for Slug {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Slug {
    type Err = BadSlug;

    fn from_str(text: &str) -> Result<Slug, BadSlug> {
        text.to_owned().try_into()
    }
}

impl TryFrom<String> for Slug {
    type Error = BadSlug;

    fn try_from(text: String) -> Result<Slug, BadSlug> {
        let is_word = |word: &str| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        };
        if text.split('-').all(is_word) {
            Ok(Slug(text))
        } else {
            Err(BadSlug(text))
        }
    }
}

impl From<Slug> for String {
    fn from(slug: Slug) -> String {
        slug.0
    }
}

#[cfg(test)]
mod tests {
    use super::Slug;

    #[test]
    fn a_slug_has_one_spelling() {
        for text in ["ascii", "count-v1", "empty-file", "2"] {
            assert_eq!(text.parse::<Slug>().unwrap().to_string(), text);
        }
        for text in [
            "", " ", "-", "Ascii", "a b", "a_b", "a--b", "-a", "a-", "a/b", "..", "a\n",
        ] {
            let refused = text.parse::<Slug>().unwrap_err().to_string();
            assert!(refused.contains("such as empty-file"), "{refused}");
        }
    }
}
