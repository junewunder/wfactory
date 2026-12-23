use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::ASSIGNMENT_DIR;
use crate::trial::ASSIGNMENT;

const BLOCKED_BY: &str = "blockedBy";
const SUB_ISSUES: &str = "subIssues";
const PARENT: &str = "parent";
const ABOUT_ITS_PARENT: &str = "reasonForRequestNotWorkToDo";
const LEFT_OUT: &str = "linkedIssuesLeftOut";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedIssue {
    pub number: u64,
    pub title: String,
    pub state: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Listed {
    Complete(Vec<LinkedIssue>),
    Incomplete {
        seen: Vec<LinkedIssue>,
        total: usize,
    },
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Parent {
    Present(LinkedIssue),
    None,
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Linked {
    pub prerequisites: Listed,
    pub sub_issues: Listed,
    pub parent: Parent,
    pub linked_issues_left_out: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GatheredList {
    nodes: Vec<LinkedIssue>,
    total_count: usize,
}

impl Linked {
    pub fn of_gathered(issue: &[u8]) -> Linked {
        match serde_json::from_slice::<Map<String, Value>>(issue) {
            Ok(issue) => Linked {
                prerequisites: Listed::in_field(&issue, BLOCKED_BY),
                sub_issues: Listed::in_field(&issue, SUB_ISSUES),
                parent: Parent::of(&issue),
                linked_issues_left_out: issue.get(LEFT_OUT).and_then(Value::as_u64),
            },
            Err(error) => Linked::unavailable(&format!(
                "the gathered {ASSIGNMENT} is not a JSON object: {error}"
            )),
        }
    }

    pub(crate) fn in_case(case: &Path) -> Linked {
        let path = case.join(ASSIGNMENT_DIR).join(ASSIGNMENT);
        match std::fs::read(&path) {
            Ok(issue) => Linked::of_gathered(&issue),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                Linked::unavailable(&format!("the case holds no gathered {ASSIGNMENT}"))
            }
            Err(error) => Linked::unavailable(&format!("cannot read {}: {error}", path.display())),
        }
    }

    fn unavailable(why: &str) -> Linked {
        Linked {
            prerequisites: Listed::Unavailable(why.to_owned()),
            sub_issues: Listed::Unavailable(why.to_owned()),
            parent: Parent::Unavailable(why.to_owned()),
            linked_issues_left_out: None,
        }
    }

    pub(crate) fn in_words(&self) -> String {
        let left_out = match self.linked_issues_left_out {
            None => String::from("unknown: the gathered issue gives no count of them"),
            Some(0) => String::from("none"),
            Some(count) => format!(
                "{count}, by accounts the factory does not read: any of them may be missing from the lists above, which count only what was kept"
            ),
        };
        [
            ("prerequisites", self.prerequisites.in_words()),
            ("sub-issues", self.sub_issues.in_words()),
            ("parent", self.parent.in_words()),
            ("linked issues left out", left_out),
        ]
        .map(|(name, words)| format!("## {name}\n{words}\n"))
        .join("\n")
    }
}

impl Listed {
    fn in_field(issue: &Map<String, Value>, field: &str) -> Listed {
        match present(issue, field).and_then(|list| shaped::<GatheredList>(list, field)) {
            Err(why) => Listed::Unavailable(why),
            Ok(GatheredList { nodes, total_count }) if total_count > nodes.len() => {
                Listed::Incomplete {
                    seen: nodes,
                    total: total_count,
                }
            }
            Ok(GatheredList { nodes, total_count }) if total_count < nodes.len() => {
                Listed::Unavailable(format!(
                    "{field} in the gathered issue contradicts itself: it lists {} and counts {total_count}",
                    nodes.len()
                ))
            }
            Ok(GatheredList { nodes, .. }) => Listed::Complete(nodes),
        }
    }

    fn in_words(&self) -> String {
        match self {
            Listed::Complete(all) if all.is_empty() => {
                String::from("complete and empty: the gathered issue has the list, with none in it")
            }
            Listed::Complete(all) => format!("complete, {} listed:\n{}", all.len(), lines(all)),
            Listed::Incomplete { seen, total } if seen.is_empty() => {
                format!("incomplete: none of {total} listed")
            }
            Listed::Incomplete { seen, total } => {
                format!(
                    "incomplete, {} of {total} listed:\n{}",
                    seen.len(),
                    lines(seen)
                )
            }
            Listed::Unavailable(why) => format!("unavailable: {why}"),
        }
    }
}

impl Parent {
    fn of(issue: &Map<String, Value>) -> Parent {
        let told_of_one = issue
            .get(ABOUT_ITS_PARENT)
            .is_some_and(|about| !about.is_null());
        match issue.get(PARENT) {
            Some(Value::Null) if told_of_one => Parent::Unavailable(String::from(
                "the gathered issue has a parent but does not say which",
            )),
            Some(Value::Null) => Parent::None,
            Some(parent) => {
                shaped(parent, PARENT).map_or_else(Parent::Unavailable, Parent::Present)
            }
            None => Parent::Unavailable(absent(PARENT)),
        }
    }

    fn in_words(&self) -> String {
        match self {
            Parent::Present(parent) => parent.in_words(),
            Parent::None => String::from("none"),
            Parent::Unavailable(why) => format!("unavailable: {why}"),
        }
    }
}

impl LinkedIssue {
    fn in_words(&self) -> String {
        let LinkedIssue {
            number,
            title,
            state,
            url,
        } = self;
        format!("{title} (#{number}, {}) {url}", state.to_lowercase())
    }
}

fn lines(issues: &[LinkedIssue]) -> String {
    issues
        .iter()
        .map(|issue| format!("- {}", issue.in_words()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn absent(field: &str) -> String {
    format!("the gathered issue has no {field} field")
}

fn present<'a>(issue: &'a Map<String, Value>, field: &str) -> Result<&'a Value, String> {
    match issue.get(field) {
        None => Err(absent(field)),
        Some(Value::Null) => Err(format!("{field} in the gathered issue is null")),
        Some(value) => Ok(value),
    }
}

fn shaped<'a, T: Deserialize<'a>>(value: &'a Value, field: &str) -> Result<T, String> {
    T::deserialize(value)
        .map_err(|error| format!("{field} in the gathered issue has another shape: {error}"))
}

#[cfg(test)]
mod tests;
