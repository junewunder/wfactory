use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::github::{hold_github, write_github};
use crate::pull_request::Gh;

const KEPT_FOR: SignedDuration = SignedDuration::from_hours(1);
const ASKED_AGAIN_WITHOUT_AN_ANSWER_AFTER: SignedDuration = SignedDuration::from_mins(10);
const PRIVATE: &str = "private";
const KEPT_IN: &str = "visibility.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    at: Timestamp,
    is_private: Option<bool>,
}

type Kept = BTreeMap<String, Seen>;

impl Gh {
    fn visibility_file(&self) -> Option<PathBuf> {
        Some(self.backoff.file()?.with_added_extension(KEPT_IN))
    }

    fn visibility_kept(&self, repository: &str) -> Option<Seen> {
        let text = std::fs::read(self.visibility_file()?).ok()?;
        let mut kept: Kept = serde_json::from_slice(&text).ok()?;
        let seen = kept.remove(&repository.to_lowercase())?;
        let holds_for = if seen.is_private.is_some() {
            KEPT_FOR
        } else {
            ASKED_AGAIN_WITHOUT_AN_ANSWER_AFTER
        };
        let age = self.clock.now().duration_since(seen.at);
        (SignedDuration::ZERO..holds_for)
            .contains(&age)
            .then_some(seen)
    }

    pub fn is_private(&self, dir: &Path, repository: &str, within: Duration) -> Option<bool> {
        if let Some(seen) = self.visibility_kept(repository) {
            return seen.is_private;
        }
        if within.is_zero() {
            return None;
        }
        let gh = Gh {
            limit: within.min(self.limit),
            ..self.impatient()
        };
        let path = format!("repos/{repository}");
        let at = self.clock.now();
        let is_private = gh
            .run(dir, &["api", &path, "--jq", ".visibility"])
            .ok()
            .map(|visibility| visibility == PRIVATE);
        self.keep_visibility(repository, Seen { at, is_private });
        is_private
    }

    fn keep_visibility(&self, repository: &str, seen: Seen) {
        let Some(file) = self.visibility_file() else {
            return;
        };
        let written = hold_github(&file).and_then(|_held| {
            let mut kept: Kept = std::fs::read(&file)
                .ok()
                .and_then(|text| serde_json::from_slice(&text).ok())
                .unwrap_or_default();
            kept.retain(|_, old| seen.at.duration_since(old.at) < KEPT_FOR);
            kept.insert(repository.to_lowercase(), seen);
            write_github(&file, &kept)
        });
        if let Err(error) = written {
            tracing::warn!(name: "github.visibility_not_kept", why = %error, "github.visibility_not_kept");
        }
    }
}
