use std::path::Path;

use machines::improvement::{Event, State};
use serde_json::{Value, json};

use crate::answers::{Accepted, Answers};
use crate::listed::{evidence, verdict_in_words};
use crate::look::{Looked, is_a_guide};

pub struct ToTakeOut<'a> {
    pub piece: &'a str,
    pub commit: &'a str,
    pub is_new_there: bool,
    pub is_a_guide: bool,
    pub observed: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Useless {
    pub id: String,
    pub verdict: Event,
    pub looked: Looked,
}

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

impl ToTakeOut<'_> {
    pub fn in_guides_or_the_files(&self) -> String {
        if !(self.is_a_guide && self.is_new_there) {
            return self.files();
        }
        let name = Path::new(self.piece).file_stem().unwrap_or_default();
        format!(
            "guides retire {} --because {}",
            name.display(),
            quoted(self.observed)
        )
    }

    pub fn files(&self) -> String {
        if self.is_new_there {
            format!("the file: {}", self.piece)
        } else {
            format!(
                "the file {} also holds what was there before. What came with it: git show --first-parent {} -- {}",
                self.piece, self.commit, self.piece
            )
        }
    }
}

pub fn how(looked: &Looked, retire: fn(&ToTakeOut<'_>) -> String) -> String {
    retire(&ToTakeOut {
        piece: &looked.piece,
        commit: &looked.commit,
        is_new_there: looked.is_new_there,
        is_a_guide: is_a_guide(&looked.piece),
        observed: &evidence(looked),
    })
}

fn useless(accepted: &Accepted<'_>) -> Option<Useless> {
    let waits = matches!(accepted.state, State::NoClearEffect | State::Worse);
    let (verdict, looked) = accepted.looked().filter(|_| waits)?;
    Some(Useless {
        id: accepted.id.to_owned(),
        verdict,
        looked: looked.clone(),
    })
}

pub fn first_to_take_out(answers: &Answers, root: &Path) -> anyhow::Result<Option<Useless>> {
    let mut found: Vec<Useless> = answers.accepted()?.iter().filter_map(useless).collect();
    found.retain(|one| root.join(&one.looked.piece).exists());
    found.sort_by_key(|one| one.verdict != Event::FoundWorse);
    Ok(found.into_iter().next())
}

impl Useless {
    pub fn in_words(&self) -> String {
        let id = &self.id;
        format!(
            "{id}, a piece to take out: {}\n\nWhat it did: {}. {}\nWhat it costs: {}\n\nNothing new is suggested until this has an answer:\n  improve take-out {id}\n  improve keep {id} --why REASON",
            self.looked.piece,
            verdict_in_words(self.verdict),
            evidence(&self.looked),
            self.looked.costs.in_words(&self.looked)
        )
    }

    pub fn json(&self) -> Value {
        json!({ "id": self.id, "verdict": verdict_in_words(self.verdict), "looked": self.looked })
    }
}
