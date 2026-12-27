mod filing;

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use wf::IssueRef;

use super::Assignment;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Split {
    pub issue: IssueRef,
    pub pieces: Vec<Piece>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Piece {
    pub key: String,
    pub title: String,
    pub reason: String,
    pub change: String,
    pub done_when: Vec<String>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub question: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedSplit {
    split: Split,
    url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceIssue {
    pub key: String,
    pub title: String,
    pub body: String,
}

impl Split {
    pub fn check(self, assignment: &Assignment) -> Result<CheckedSplit, String> {
        let assigned = assignment.issue_ref()?;
        if self.issue != assigned {
            return Err(format!(
                "the split is of {} but the assignment is {}: name the assigned issue in `issue`",
                shown(&self.issue),
                shown(&assigned)
            ));
        }
        let mut refusals: Vec<String> = self.too_few().into_iter().collect();
        for piece in &self.pieces {
            refusals.extend(piece.refusals(&assignment.body));
        }
        let misnamed = self.misnamed();
        if misnamed.is_empty() {
            refusals.extend(self.stuck());
        }
        refusals.extend(misnamed);
        if refusals.is_empty() {
            Ok(CheckedSplit {
                split: self,
                url: assignment.url.clone(),
            })
        } else {
            Err(refusals.join("\n"))
        }
    }

    fn too_few(&self) -> Option<String> {
        match self.pieces.as_slice() {
            [] => Some(
                "the split has no pieces: describe two or more, or work the issue whole".to_owned(),
            ),
            [only] => Some(format!(
                "piece `{}` is the only piece: add the piece that holds the rest of the issue, or work the issue whole",
                only.key
            )),
            _ => None,
        }
    }

    fn misnamed(&self) -> Vec<String> {
        let mut keys = BTreeSet::new();
        let mut refusals: Vec<String> = self
            .pieces
            .iter()
            .filter(|piece| !keys.insert(piece.key.as_str()))
            .map(|piece| {
                format!(
                    "piece `{}` shares its key with another piece: give each piece its own key",
                    piece.key
                )
            })
            .collect();
        for piece in &self.pieces {
            for need in &piece.needs {
                if !keys.contains(need.as_str()) {
                    refusals.push(format!(
                        "piece `{}` needs `{need}`, which is no piece of this split: name a piece by its key, or drop the need",
                        piece.key
                    ));
                }
            }
        }
        refusals
    }

    fn stuck(&self) -> Option<String> {
        let ordered = match self.in_order() {
            Ok(ordered) => ordered,
            Err(cycle) => {
                return Some(format!(
                    "the pieces need each other in a cycle, {}: drop one of these needs, or merge the pieces",
                    named(&cycle, " needs ")
                ));
            }
        };
        let mut startable = BTreeSet::new();
        for piece in &ordered {
            if piece.question.is_none()
                && piece
                    .needs
                    .iter()
                    .all(|need| startable.contains(need.as_str()))
            {
                startable.insert(piece.key.as_str());
            }
        }
        if ordered.is_empty() || !startable.is_empty() {
            return None;
        }
        let asking: Vec<&str> = ordered
            .iter()
            .filter(|piece| piece.question.is_some())
            .map(|piece| piece.key.as_str())
            .collect();
        Some(format!(
            "no piece could start, since each has a question or needs a piece that does (asking: {}): move what can go ahead without an answer into a piece with no question that needs none of these, or ask a project approver before splitting",
            named(&asking, ", ")
        ))
    }

    fn in_order(&self) -> Result<Vec<&Piece>, Vec<&str>> {
        let mut ordered: Vec<&Piece> = Vec::new();
        let mut placed: BTreeSet<&str> = BTreeSet::new();
        let mut left: Vec<&Piece> = self.pieces.iter().collect();
        while !left.is_empty() {
            let (ready, waiting): (Vec<&Piece>, Vec<&Piece>) =
                left.into_iter().partition(|piece| {
                    piece
                        .needs
                        .iter()
                        .all(|need| placed.contains(need.as_str()))
                });
            if ready.is_empty() {
                return Err(cycle_among(&waiting));
            }
            placed.extend(ready.iter().map(|piece| piece.key.as_str()));
            ordered.extend(ready);
            left = waiting;
        }
        Ok(ordered)
    }
}

impl Piece {
    fn refusals(&self, body: &str) -> Vec<String> {
        let key = &self.key;
        let mut refusals = Vec::new();
        if !is_key(key) {
            refusals.push(format!(
                "piece `{key}` (titled {:?}) has a key that is not lowercase letters, digits and dashes: rename it",
                self.title
            ));
        }
        for (field, text) in [
            ("title", Some(&self.title)),
            ("change", Some(&self.change)),
            ("question", self.question.as_ref()),
        ] {
            if text.is_some_and(|text| text.trim().is_empty()) {
                refusals.push(format!(
                    "piece `{key}` has a blank `{field}`: write it{}",
                    if field == "question" {
                        ", or leave it out"
                    } else {
                        ""
                    }
                ));
            }
        }
        if !quotes(body, &self.reason) {
            refusals.push(format!(
                "piece `{key}` gives a reason that does not occur word for word in the issue's body: copy the sentence of the body that says why this piece is wanted"
            ));
        }
        if self.done_when.is_empty() {
            refusals.push(format!(
                "piece `{key}` has no `Done when` item: if it proves another piece, merge it into that piece; if another piece proves it, merge that piece into it; otherwise write what shows it is done"
            ));
        } else if self.done_when.iter().any(|item| item.trim().is_empty()) {
            refusals.push(format!(
                "piece `{key}` has a blank `Done when` item: write what shows the piece is done, or drop the item"
            ));
        }
        refusals
    }

    fn body(&self, issue: &IssueRef, url: &str) -> String {
        let reason = self
            .reason
            .trim()
            .lines()
            .map(|line| format!("> {line}").trim_end().to_owned())
            .collect::<Vec<String>>()
            .join("\n");
        let done_when = self
            .done_when
            .iter()
            .map(|item| {
                let lines: Vec<&str> = item.trim().lines().collect();
                format!("- {}", lines.join("\n  "))
            })
            .collect::<Vec<String>>()
            .join("\n");
        let mut body = format!(
            "{reason}\n\nSplit from [{}]({url}).\n\n{}\n\n## Done when\n\n{done_when}\n",
            shown(issue),
            self.change.trim()
        );
        if let Some(question) = &self.question {
            body.push_str(&format!(
                "\n## Question for the project\n\n{}\n",
                question.trim()
            ));
        }
        body
    }
}

impl CheckedSplit {
    pub fn render(&self) -> Vec<PieceIssue> {
        self.split
            .pieces
            .iter()
            .map(|piece| PieceIssue {
                key: piece.key.clone(),
                title: piece.title.trim().to_owned(),
                body: piece.body(&self.split.issue, &self.url),
            })
            .collect()
    }
}

fn cycle_among<'a>(waiting: &[&'a Piece]) -> Vec<&'a str> {
    let mut path: Vec<&str> = Vec::new();
    let mut next = waiting.first().copied();
    while let Some(piece) = next {
        let key = piece.key.as_str();
        if let Some(start) = path.iter().position(|seen| *seen == key) {
            path.push(key);
            return path.split_off(start);
        }
        path.push(key);
        next = waiting
            .iter()
            .copied()
            .find(|other| piece.needs.contains(&other.key));
    }
    path
}

fn shown(issue: &IssueRef) -> String {
    format!("{}#{}", issue.repo, issue.number)
}

fn named(keys: &[&str], between: &str) -> String {
    keys.iter()
        .map(|key| format!("`{key}`"))
        .collect::<Vec<String>>()
        .join(between)
}

fn is_key(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn quotes(body: &str, reason: &str) -> bool {
    let [body, reason] =
        [body, reason].map(|text| text.split_whitespace().collect::<Vec<&str>>().join(" "));
    !reason.is_empty()
        && body.char_indices().any(|(at, _)| {
            body[at..].starts_with(&reason)
                && !inside_a_word(&body, at)
                && !inside_a_word(&body, at + reason.len())
        })
}

fn inside_a_word(text: &str, at: usize) -> bool {
    let (before, after) = text.split_at(at);
    before
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
        && after.chars().next().is_some_and(char::is_alphanumeric)
}

#[cfg(test)]
pub mod tests;
