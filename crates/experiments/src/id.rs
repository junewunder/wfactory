use std::fmt::{Display, Formatter};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const PREFIX: &str = "E-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(u32);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{0:?} is no experiment id: write E- and the number in at least three digits, such as E-001"
)]
pub struct BadId(String);

impl Id {
    pub const FIRST: Id = Id(1);

    #[must_use]
    pub fn next(self) -> Id {
        Id(self.0.saturating_add(1))
    }

    #[must_use]
    pub fn previous(self) -> Option<Id> {
        self.0.checked_sub(1).map(Id).filter(|id| *id >= Id::FIRST)
    }

    pub fn seed(self) -> u64 {
        self.0.into()
    }
}

impl Display for Id {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{PREFIX}{:03}", self.0)
    }
}

impl FromStr for Id {
    type Err = BadId;

    fn from_str(text: &str) -> Result<Id, BadId> {
        text.strip_prefix(PREFIX)
            .and_then(|number| number.parse().ok())
            .map(Id)
            .filter(|id| *id >= Id::FIRST && id.to_string() == text)
            .ok_or_else(|| BadId(text.to_owned()))
    }
}

impl TryFrom<String> for Id {
    type Error = BadId;

    fn try_from(text: String) -> Result<Id, BadId> {
        text.parse()
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::Id;

    #[test]
    fn an_id_has_one_spelling_and_keeps_counting_past_three_digits() {
        assert_eq!(Id::FIRST.to_string(), "E-001");
        let last_of_three: Id = "E-999".parse().unwrap();
        assert_eq!(last_of_three.next().to_string(), "E-1000");
        assert_eq!(last_of_three.next().previous(), Some(last_of_three));
        assert_eq!(Id::FIRST.previous(), None);
        assert!(last_of_three < "E-1000".parse().unwrap());
        for other in ["E-1", "E-0001", "e-001", "E-000", "E-+01", "001", "E-"] {
            let refused = other.parse::<Id>().unwrap_err().to_string();
            assert!(refused.contains("such as E-001"), "{refused}");
        }
    }
}
