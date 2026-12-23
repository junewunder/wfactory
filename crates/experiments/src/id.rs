use std::fmt::{Debug, Display, Formatter};
use std::hash::Hash;
use std::marker::PhantomData;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub trait Kind: Debug + Copy + Ord + Hash {
    const PREFIX: &'static str;
    const NOUN: &'static str;
    const RESTORE: Option<&'static str>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OfExperiments {}

impl Kind for OfExperiments {
    const PREFIX: &'static str = "E-";
    const NOUN: &'static str = "experiment";
    const RESTORE: Option<&'static str> =
        Some("restore each deleted record and close it as abandoned");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OfAdoptions {}

impl Kind for OfAdoptions {
    const PREFIX: &'static str = "A-";
    const NOUN: &'static str = "adoption";
    const RESTORE: Option<&'static str> = Some("restore each deleted record");
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OfRetirements {}

impl Kind for OfRetirements {
    const PREFIX: &'static str = "R-";
    const NOUN: &'static str = "retirement";
    const RESTORE: Option<&'static str> = None;
}

pub type Id = Numbered<OfExperiments>;
pub type AdoptionId = Numbered<OfAdoptions>;
pub type RetirementId = Numbered<OfRetirements>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String", bound = "K: Kind")]
pub struct Numbered<K>(u32, PhantomData<K>);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "{text:?} is no {noun} id: write {prefix} and the number in at least three digits, such as {prefix}001"
)]
pub struct BadId {
    text: String,
    noun: &'static str,
    prefix: &'static str,
}

impl<K: Kind> Numbered<K> {
    pub const FIRST: Self = Self::of(1);

    const fn of(number: u32) -> Self {
        Self(number, PhantomData)
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self::of(self.0.saturating_add(1))
    }

    #[must_use]
    pub fn previous(self) -> Option<Self> {
        self.0
            .checked_sub(1)
            .map(Self::of)
            .filter(|id| *id >= Self::FIRST)
    }

    pub fn seed(self) -> u64 {
        self.0.into()
    }
}

impl<K: Kind> Display for Numbered<K> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{:03}", K::PREFIX, self.0)
    }
}

impl<K: Kind> FromStr for Numbered<K> {
    type Err = BadId;

    fn from_str(text: &str) -> Result<Self, BadId> {
        text.strip_prefix(K::PREFIX)
            .and_then(|number| number.parse().ok())
            .map(Self::of)
            .filter(|id| *id >= Self::FIRST && id.to_string() == text)
            .ok_or_else(|| BadId {
                text: text.to_owned(),
                noun: K::NOUN,
                prefix: K::PREFIX,
            })
    }
}

impl<K: Kind> TryFrom<String> for Numbered<K> {
    type Error = BadId;

    fn try_from(text: String) -> Result<Self, BadId> {
        text.parse()
    }
}

impl<K: Kind> From<Numbered<K>> for String {
    fn from(id: Numbered<K>) -> String {
        id.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{AdoptionId, Id};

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

    #[test]
    fn an_adoption_id_counts_apart_and_is_never_read_as_an_experiment_id() {
        assert_eq!(AdoptionId::FIRST.to_string(), "A-001");
        let refused = "E-001".parse::<AdoptionId>().unwrap_err().to_string();
        assert!(refused.contains("such as A-001"), "{refused}");
        assert!("A-001".parse::<Id>().is_err());
    }
}
