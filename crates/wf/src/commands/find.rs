use jiff::Timestamp;
use serde::Serialize;
use tracker::{Place, Search};

use super::{Call, table};
use crate::output::Render;

pub(super) fn find(words: &str, only: Option<Place>, call: Call<'_>) -> anyhow::Result<()> {
    let search = call.tracker(|tracker| tracker.find(words, only))?;
    call.out.show(&Shown {
        search,
        now: call.now,
    })
}

#[derive(Debug, Serialize)]
struct Shown {
    #[serde(flatten)]
    search: Search,
    #[serde(skip)]
    now: Timestamp,
}

impl Shown {
    fn nothing(&self) -> String {
        let places: Vec<&str> = self
            .search
            .places
            .iter()
            .map(|place| place.plural())
            .collect();
        let of_units = self
            .search
            .places
            .iter()
            .any(|place| *place != Place::Question);
        let of_questions = self.search.places.contains(&Place::Question);
        let counted: Vec<String> = [
            (of_units, self.search.units, "unit"),
            (of_questions, self.search.questions, "question"),
        ]
        .into_iter()
        .filter(|(searched, ..)| *searched)
        .map(|(_, count, what)| match count {
            1 => format!("1 {what}"),
            count => format!("{count} {what}s"),
        })
        .collect();
        format!(
            "Nothing found for {}. Searched: {} ({}).",
            self.search.words.join(", "),
            places.join(", "),
            counted.join(", ")
        )
    }
}

impl Render for Shown {
    fn human(&self) -> String {
        if self.search.found.is_empty() {
            return self.nothing();
        }
        let asked = self.search.words.len();
        let mut rows =
            vec![["FOUND", "STATE", "AGE", "WORDS", "TEXTS", "WHERE", "TEXT"].map(String::from)];
        rows.extend(self.search.found.iter().map(|found| {
            [
                found.subject.to_string(),
                found.state.clone(),
                lane::age_in_words(self.now.duration_since(found.created_at)),
                format!("{} of {asked}", found.words.len()),
                found.texts.to_string(),
                found.shown.to_string(),
                found.text.clone(),
            ]
        }));
        table(&rows)
    }
}
