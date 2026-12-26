use std::io::ErrorKind;
use std::path::Path;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::ToolAnswer;
use crate::words::{GithubRead, LEFT_OUT, with_texts_apart};

pub const KEPT_TEXTS_FILE: &str = "kept-github-texts.json";
pub(crate) const NOT_KEPT_FOR_A_TRIAL: &str =
    "this session never reaches GitHub, and that is not among the texts kept for it";
const NO_COMMENTS: &str = "not kept: only the title and body are given here, as they stood at asOf";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptText {
    pub number: u64,
    pub pull_request: bool,
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptTexts {
    pub as_of: Timestamp,
    pub texts: Vec<KeptText>,
}

impl KeptTexts {
    pub fn in_state_dir(state_dir: &Path) -> Result<Option<KeptTexts>, String> {
        let path = state_dir.join(KEPT_TEXTS_FILE);
        match std::fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text)
                .map(Some)
                .map_err(|error| format!("{} holds no kept texts: {error}", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        }
    }

    pub fn write_in(&self, state_dir: &Path) -> std::io::Result<()> {
        std::fs::write(state_dir.join(KEPT_TEXTS_FILE), serde_json::to_vec(self)?)
    }

    pub fn not_kept(&self) -> String {
        let numbers: Vec<String> = self
            .texts
            .iter()
            .map(|text| format!("#{}", text.number))
            .collect();
        format!(
            "{NOT_KEPT_FOR_A_TRIAL}: read {}, or work from the assignment you were given",
            numbers.join(", ")
        )
    }

    pub fn answer(&self, kind: GithubRead, number: u64) -> Result<ToolAnswer, String> {
        let kept = self
            .texts
            .iter()
            .find(|text| kind != GithubRead::Job && text.number == number);
        let Some(KeptText {
            number,
            pull_request,
            title,
            body,
        }) = kept
        else {
            return Err(self.not_kept());
        };
        let of = match pull_request {
            true => format!("pull request {number}"),
            false => format!("issue {number}"),
        };
        let shown = json!({
            LEFT_OUT: {"comments": NO_COMMENTS},
            "asOf": self.as_of,
            "number": number,
            "isPullRequest": pull_request,
            "title": title,
            "body": body,
        });
        Ok(with_texts_apart(shown, &of))
    }
}
