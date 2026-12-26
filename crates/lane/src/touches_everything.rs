use crate::Error;
use crate::check::Globs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TouchesEverything(Globs);

impl TouchesEverything {
    pub fn new(
        patterns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<TouchesEverything, Error> {
        let globs = Globs::new(patterns, |pattern, why| {
            Error::BadTouchesEverythingPattern { pattern, why }
        })?;
        Ok(TouchesEverything(globs))
    }

    pub fn names_none(&self) -> bool {
        self.0.patterns().is_empty()
    }

    pub fn names(&self, path: &str) -> bool {
        self.0.matches(path)
    }
}
