use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::bench::Case;
use crate::exchange::{Exchanged, read_input, written_input};
use crate::source::Library;

const RAISES: &str = "raises ";
const SOURCE_CHARACTERS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rulings {
    pub function: String,
    pub rulings: Vec<Ruling>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ruling {
    pub question: i64,
    pub source: String,
    pub chose: String,
    pub words: String,
    pub wants: Wants,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wants {
    Answers(BTreeMap<String, String>),
    Waived,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub question: i64,
    pub words: String,
    pub input: String,
    pub ruled: String,
    pub original: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ruled {
    pub cases: Vec<Case>,
    pub applied: Vec<Applied>,
}

pub fn short_source(digest: &str) -> String {
    digest.chars().take(SOURCE_CHARACTERS).collect()
}

pub fn is_short_source(written: &str) -> bool {
    written.len() == SOURCE_CHARACTERS
        && written
            .chars()
            .all(|digit| matches!(digit, '0'..='9' | 'a'..='f'))
}

pub fn read_wanted(line: &str) -> Option<(String, String)> {
    let case = Case::read(line)?;
    let answer = match case.answer.strip_prefix(RAISES) {
        Some(exception) => {
            let is_a_name = !exception.is_empty()
                && exception
                    .chars()
                    .all(|letter| letter.is_alphanumeric() || letter == '_');
            is_a_name.then(|| case.answer.clone())?
        }
        None => Exchanged::read(&case.answer)?.written(),
    };
    Some((written_input(&case.input), answer))
}

impl Ruling {
    pub fn needs_confirmation(&self, function: &str, library: &Library) -> bool {
        !library
            .functions
            .iter()
            .any(|now| now.original() == function && short_source(&now.source) == self.source)
    }
}

impl Rulings {
    pub fn none(function: &str) -> Rulings {
        Rulings {
            function: String::from(function),
            rulings: Vec::new(),
        }
    }

    pub fn read(written: &str) -> Result<Rulings, String> {
        let rulings: Rulings = serde_json::from_str(written).map_err(|error| error.to_string())?;
        for ruling in &rulings.rulings {
            let Wants::Answers(answers) = &ruling.wants else {
                continue;
            };
            for (input, answer) in answers {
                let line = format!("{input}\t=> {answer}");
                if read_wanted(&line).as_ref() != Some(&(input.clone(), answer.clone())) {
                    return Err(format!(
                        "its ruling on q:{} covers {line:?}, which is not an input and its answer as compare writes them",
                        ruling.question
                    ));
                }
            }
        }
        Ok(rulings)
    }

    pub fn written(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self)
            .map(|written| format!("{written}\n"))
            .map_err(|error| error.to_string())
    }

    pub fn add(&mut self, ruling: Ruling) {
        if !self.rulings.contains(&ruling) {
            self.rulings.push(ruling);
        }
    }

    pub fn waiver(&self) -> Option<&Ruling> {
        self.rulings
            .last()
            .filter(|ruling| ruling.wants == Wants::Waived)
    }

    pub fn cover(&self, input: &str) -> bool {
        self.rulings.iter().any(|ruling| match &ruling.wants {
            Wants::Answers(answers) => answers.contains_key(input),
            Wants::Waived => false,
        })
    }

    fn answers(&self) -> BTreeMap<&str, (&Ruling, &str)> {
        let mut latest = BTreeMap::new();
        for ruling in &self.rulings {
            if let Wants::Answers(answers) = &ruling.wants {
                for (input, answer) in answers {
                    latest.insert(input.as_str(), (ruling, answer.as_str()));
                }
            }
        }
        latest
    }

    pub fn over(&self, mut cases: Vec<Case>) -> Ruled {
        let answers = self.answers();
        let mut applied = Vec::new();
        for case in &mut cases {
            let input = written_input(&case.input);
            if let Some((ruling, ruled)) = answers.get(input.as_str()) {
                let original = std::mem::replace(&mut case.answer, String::from(*ruled));
                applied.push(ruling.applied(input, ruled, Some(original)));
            }
        }
        Ruled { cases, applied }
    }

    pub fn over_and_beyond(&self, cases: Vec<Case>) -> Ruled {
        let Ruled {
            mut cases,
            mut applied,
        } = self.over(cases);
        let asked: BTreeSet<String> = applied.iter().map(|ruled| ruled.input.clone()).collect();
        for (written, (ruling, ruled)) in self.answers() {
            if !asked.contains(written)
                && let Some(input) = read_input(written)
            {
                cases.push(Case {
                    input,
                    answer: String::from(ruled),
                });
                applied.push(ruling.applied(String::from(written), ruled, None));
            }
        }
        Ruled { cases, applied }
    }
}

impl Ruling {
    fn applied(&self, input: String, ruled: &str, original: Option<String>) -> Applied {
        Applied {
            question: self.question,
            words: self.words.clone(),
            input,
            ruled: String::from(ruled),
            original,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Ruling, Rulings, Wants};
    use crate::bench::Case;

    const INPUT: &str = "whole 7\twhole 0";

    fn ruling(question: i64, wants: Wants) -> Ruling {
        Ruling {
            question,
            source: String::from("0123456789ab"),
            chose: String::from("No pages"),
            words: String::from("nothing to print"),
            wants,
        }
    }

    fn answering(answer: &str) -> Wants {
        Wants::Answers(BTreeMap::from([(INPUT.into(), answer.into())]))
    }

    fn answered(rulings: &Rulings) -> String {
        let case = Case::read(&format!("{INPUT}\t=> raises ZeroDivisionError")).unwrap();
        rulings.over(vec![case]).cases[0].answer.clone()
    }

    #[test]
    fn the_last_ruling_counts_even_when_its_question_has_the_id_of_an_earlier_one() {
        let mut rulings = Rulings::none("catalogue.page_count:page_count");
        rulings.add(ruling(1, answering("whole 0")));
        rulings.add(ruling(1, answering("whole 0")));
        assert_eq!(rulings.rulings.len(), 1, "one answer is written once");
        rulings.add(ruling(1, answering("whole 1")));
        assert_eq!(answered(&rulings), "whole 1");

        rulings.add(ruling(2, Wants::Waived));
        assert!(rulings.waiver().is_some());
        rulings.add(ruling(3, answering("whole 2")));
        assert!(rulings.waiver().is_none(), "a later ruling wants a port");
        assert_eq!(answered(&rulings), "whole 2");

        let written = rulings.written().unwrap();
        assert_eq!(Rulings::read(&written), Ok(rulings));
        let unreadable = written.replace("whole 2", "2");
        assert!(Rulings::read(&unreadable).is_err());
    }
}
