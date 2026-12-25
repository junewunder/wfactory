use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::doing::Doing;
use crate::disk_usage::age_in_words;

const LAST_ANSWERS_FILE: &str = "machines-last-answered.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LastAnswer {
    at: Timestamp,
    says: String,
    has_a_stack_lander: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct LastKnown {
    #[serde(flatten)]
    answer: LastAnswer,
    age_seconds: u64,
}

impl LastKnown {
    pub(super) fn says(&self) -> String {
        format!(
            "Its last known state is from {}: {}",
            age_in_words(self.age_seconds),
            self.answer.says
        )
    }
}

pub(super) struct Kept(BTreeMap<String, LastAnswer>);

impl Kept {
    pub(super) fn read(state_dir: &Path) -> Kept {
        let path = state_dir.join(LAST_ANSWERS_FILE);
        let answers = match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error.to_string()),
            Ok(text) => serde_json::from_slice(&text).map_err(|error| error.to_string()),
        };
        Kept(answers.unwrap_or_else(|why| {
            tracing::warn!(
                name: "status.last_answers_unread",
                path = %path.display(),
                why,
                "status.last_answers_unread"
            );
            BTreeMap::new()
        }))
    }

    pub(super) fn keep(&mut self, machine: &str, doing: &Doing, now: Timestamp) {
        let answer = LastAnswer {
            at: now,
            says: doing.says.clone(),
            has_a_stack_lander: doing.lands_stacks.has_one(),
        };
        self.0.insert(machine.to_owned(), answer);
    }

    pub(super) fn last_known(&self, machine: &str, now: Timestamp) -> Option<LastKnown> {
        let answer = self.0.get(machine)?.clone();
        let age = now.duration_since(answer.at).as_secs();
        Some(LastKnown {
            answer,
            age_seconds: u64::try_from(age).unwrap_or(0),
        })
    }

    pub(super) fn write(&self, state_dir: &Path) {
        let written = tempfile::NamedTempFile::new_in(state_dir).and_then(|file| {
            serde_json::to_writer(file.as_file(), &self.0)?;
            file.persist(state_dir.join(LAST_ANSWERS_FILE))?;
            Ok(())
        });
        if let Err(error) = written {
            tracing::warn!(
                name: "status.last_answers_not_kept",
                why = %error,
                "status.last_answers_not_kept"
            );
        }
    }
}
