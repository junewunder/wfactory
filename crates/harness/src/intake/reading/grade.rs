use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{PARTS, Reading, unfenced};
use crate::intake::assignment::parse;

pub const GRADE_FORMAT: &str = r#"Answer with one JSON object and nothing else, with every key of this one:
{
  "outcome": {"verdict": "agrees", "words": "words from the reading's outcome"},
  "scope.in": {"verdict": "contradicts", "words": "words from its scope.in"},
  "scope.out": {"verdict": "agrees", "words": ""},
  "decisions": {"verdict": "adds", "words": "words from its decisions"},
  "proof": {"verdict": "agrees", "words": "words from its proof"}
}
`verdict` says how that part of the reading stands to the reference:
- "contradicts" when anything it states is at odds with the reference
- "adds" when nothing is at odds, but it states something the reference does not hold
- "agrees" when the reference holds all it states, in whatever words
Something a part leaves out is neither. An empty `scope.out` states that nothing is ruled out, and an empty `decisions` that no decision is open.
`words` are the ones the verdict rests on, copied exactly and unbroken from one text of that part of the reading. They are "" for an empty part, and only for one."#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Grade {
    marks: BTreeMap<String, Mark>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    verdict: Verdict,
    words: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Agrees,
    Contradicts,
    Adds,
}

impl Grade {
    pub fn from_answer(answer: &str, reading: &Reading) -> Result<Grade, String> {
        let marks: BTreeMap<String, Mark> = parse(unfenced(answer)).map_err(|error| {
            format!("the answer is not a grade: {error}. Answer in the JSON asked for")
        })?;
        let mut refusals: Vec<String> = marks
            .keys()
            .filter(|part| !PARTS.contains(&part.as_str()))
            .map(|part| format!("the answer grades `{part}`, which a reading does not have"))
            .collect();
        for (part, texts) in reading.parts() {
            match marks.get(part) {
                None => refusals.push(format!("the answer has no `{part}`: add it")),
                Some(mark) => refusals.extend(mark.misquotes(part, &texts)),
            }
        }
        if refusals.is_empty() {
            Ok(Grade { marks })
        } else {
            Err(refusals.join("\n"))
        }
    }

    pub fn verdict(&self, part: &str) -> Option<Verdict> {
        self.marks.get(part).map(|mark| mark.verdict)
    }
}

impl Mark {
    fn misquotes(&self, part: &str, texts: &[&str]) -> Option<String> {
        let words = one_spaced(&self.words);
        let quoted = if texts.is_empty() || words.is_empty() {
            texts.is_empty() && words.is_empty()
        } else {
            texts.iter().any(|text| one_spaced(text).contains(&words))
        };
        (!quoted).then(|| {
            format!(
                "the words quoted for `{part}` are not in that part of the reading: {:?}",
                self.words
            )
        })
    }
}

fn one_spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use wf::{Value, json};

    use super::*;

    fn reading() -> Reading {
        let answer = json!({
            "outcome": "The page greets\nits reader.",
            "scope": {"in": ["The first page", "The door"], "out": []},
            "decisions": [{"question": "Which greeting?", "whose": "owner"}],
            "proof": ["A test reads the greeting."]
        });
        Reading::from_answer(&answer.to_string()).unwrap()
    }

    fn answer() -> Value {
        json!({
            "outcome": {"verdict": "agrees", "words": "greets its reader"},
            "scope.in": {"verdict": "contradicts", "words": "The door"},
            "scope.out": {"verdict": "agrees", "words": ""},
            "decisions": {"verdict": "adds", "words": "owner"},
            "proof": {"verdict": "agrees", "words": "A test"}
        })
    }

    fn refusal(change: impl FnOnce(&mut Value)) -> String {
        let mut answer = answer();
        change(&mut answer);
        Grade::from_answer(&answer.to_string(), &reading()).unwrap_err()
    }

    #[test]
    fn a_grade_holds_a_verdict_for_each_part_and_is_kept_as_it_was_given() {
        for text in [
            answer().to_string(),
            format!("```json\n{:#}\n```", answer()),
        ] {
            let grade = Grade::from_answer(&text, &reading()).unwrap();
            assert_eq!(
                PARTS.map(|part| grade.verdict(part).unwrap()),
                [
                    Verdict::Agrees,
                    Verdict::Contradicts,
                    Verdict::Agrees,
                    Verdict::Adds,
                    Verdict::Agrees
                ]
            );
            assert_eq!(serde_json::to_value(&grade).unwrap(), answer());
        }
    }

    #[test]
    fn the_example_a_grader_is_shown_names_every_part_and_verdict() {
        let start = GRADE_FORMAT.find('{').unwrap();
        let end = GRADE_FORMAT.find("\n}").unwrap() + 2;
        let shown: BTreeMap<String, Mark> = parse(&GRADE_FORMAT[start..end]).unwrap();
        assert_eq!(shown.len(), PARTS.len());
        for part in PARTS {
            assert!(shown.contains_key(part), "{part}");
        }
        for verdict in [Verdict::Agrees, Verdict::Contradicts, Verdict::Adds] {
            assert!(shown.values().any(|mark| mark.verdict == verdict));
        }
    }

    #[test]
    fn a_part_without_a_grade_and_a_grade_without_a_part_are_refused_by_name() {
        for part in PARTS {
            let refused = refusal(|answer| {
                answer.as_object_mut().unwrap().remove(part);
            });
            assert_eq!(refused, format!("the answer has no `{part}`: add it"));
        }
        let refused = refusal(|answer| answer["style"] = answer["proof"].clone());
        assert!(refused.contains("`style`"), "{refused}");
        let refused = refusal(|answer| answer["proof"]["verdict"] = json!("unsure"));
        assert!(refused.contains("proof.verdict"), "{refused}");
    }

    #[test]
    fn words_that_are_not_in_the_graded_part_are_refused() {
        for (part, words) in [
            ("outcome", "The page greets nobody"),
            ("outcome", " "),
            ("scope.in", "The first page The door"),
            ("scope.out", "The door"),
            ("proof", "Which greeting?"),
        ] {
            let refused = refusal(|answer| answer[part]["words"] = json!(words));
            assert_eq!(refused.lines().count(), 1, "{refused}");
            assert!(refused.contains(&format!("`{part}`")), "{refused}");
        }
    }
}
