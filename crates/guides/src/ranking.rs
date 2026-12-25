use std::collections::{BTreeMap, BTreeSet};

use crate::cues::words;
use crate::passages::Passage;

const A_WORD_IN_A_HEADING: f64 = 3.0;
const MOST_FOR_A_WORD_IN_A_BODY: f64 = 2.2;
const _: () = assert!(
    A_WORD_IN_A_HEADING > MOST_FOR_A_WORD_IN_A_BODY,
    "a word in a heading weighs more than any number of the same word in a body"
);
const SHARE_THAT_LENGTH_COUNTS_FOR: f64 = 0.75;

const SAY_NOTHING_OF_THE_SUBJECT: &str = "about after all also an and any are as at be been before but by can could did didn do does doesn doing don for from get had has have how if in into is isn it its just me may might my no not of on one or our out over should so some than that the their them then there these they this those to too up us was we were what when where which while who why will with would you your";

#[derive(Debug)]
pub struct Question {
    words: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Weights(BTreeMap<String, f64>);

struct Counted {
    in_heading: BTreeSet<String>,
    in_body: BTreeMap<String, u32>,
    length: u32,
}

impl Question {
    pub fn read(text: &str) -> Option<Question> {
        let empty: BTreeSet<&str> = SAY_NOTHING_OF_THE_SUBJECT.split(' ').collect();
        let words: BTreeSet<String> = words::plain(text)
            .filter(|word| !empty.contains(word.as_str()) && !is_one_letter(word))
            .map(|word| stem(&word))
            .collect();
        (!words.is_empty()).then_some(Question { words })
    }

    pub fn best<'p>(&self, passages: &'p [Passage]) -> (Vec<&'p Passage>, Weights) {
        let counted: Vec<Counted> = passages.iter().map(Counted::of).collect();
        let weights = self.weights(&counted);
        let count = f64::from(u32::try_from(counted.len()).unwrap_or(u32::MAX)).max(1.0);
        let usual_length = counted
            .iter()
            .map(|passage| f64::from(passage.length))
            .sum::<f64>()
            / count;
        let mut scored: Vec<(f64, &Passage)> = counted
            .iter()
            .map(|counted| counted.score(&weights, usual_length.max(1.0)))
            .zip(passages)
            .filter(|(score, _)| *score > 0.0)
            .collect();
        scored.sort_by(|(one, _), (other, _)| other.total_cmp(one));
        let best = scored.into_iter().map(|(_, passage)| passage).collect();
        (best, weights)
    }

    fn weights(&self, counted: &[Counted]) -> Weights {
        let weights = self.words.iter().filter_map(|word| {
            let has_it = |has: bool| {
                let passages = counted.iter().filter(|passage| passage.has(word) == has);
                f64::from(u32::try_from(passages.count()).unwrap_or(u32::MAX))
            };
            let (with, without) = (has_it(true), has_it(false));
            let rarity = (1.0 + (without + 0.5) / (with + 0.5)).ln();
            (with > 0.0).then(|| (word.clone(), rarity * rarity))
        });
        Weights(weights.collect())
    }
}

impl Weights {
    pub fn of(&self, text: &str) -> f64 {
        let words: BTreeSet<String> = stems(text).collect();
        words.iter().filter_map(|word| self.0.get(word)).sum()
    }
}

impl Counted {
    fn of(passage: &Passage) -> Counted {
        let mut in_body: BTreeMap<String, u32> = BTreeMap::new();
        let mut length = 0;
        for word in stems(&passage.body) {
            *in_body.entry(word).or_default() += 1;
            length += 1;
        }
        Counted {
            in_heading: stems(&passage.heading).collect(),
            in_body,
            length,
        }
    }

    fn has(&self, word: &str) -> bool {
        self.in_heading.contains(word) || self.in_body.contains_key(word)
    }

    fn score(&self, weights: &Weights, usual_length: f64) -> f64 {
        let longer = f64::from(self.length) / usual_length;
        let damping = (MOST_FOR_A_WORD_IN_A_BODY - 1.0)
            * (1.0 - SHARE_THAT_LENGTH_COUNTS_FOR + SHARE_THAT_LENGTH_COUNTS_FOR * longer);
        let words = weights.0.iter().map(|(word, weight)| {
            let times = f64::from(self.in_body.get(word).copied().unwrap_or(0));
            let body = MOST_FOR_A_WORD_IN_A_BODY * times / (times + damping);
            let heading = if self.in_heading.contains(word) {
                A_WORD_IN_A_HEADING
            } else {
                0.0
            };
            weight * (body + heading)
        });
        words.sum()
    }
}

fn is_one_letter(word: &str) -> bool {
    word.len() == 1 && word.starts_with(|letter: char| letter.is_ascii_alphabetic())
}

fn stems(text: &str) -> impl Iterator<Item = String> {
    words::plain(text).map(|word| stem(&word))
}

fn stem(word: &str) -> String {
    if !word.bytes().all(|letter| letter.is_ascii_lowercase()) {
        return word.to_owned();
    }
    let singular = match word.strip_suffix("ies") {
        Some(start) if start.len() > 1 => format!("{start}y"),
        _ => match word.strip_suffix('s') {
            Some(start) if start.len() > 2 && !start.ends_with(['s', 'u', 'i']) => start.to_owned(),
            _ => word.to_owned(),
        },
    };
    let without_ending = ["ing", "ed"]
        .iter()
        .find_map(|ending| singular.strip_suffix(ending))
        .filter(|start| start.len() > 2 && start.contains(['a', 'e', 'i', 'o', 'u', 'y']))
        .unwrap_or(&singular);
    let without_e = without_ending
        .strip_suffix('e')
        .filter(|start| start.len() > 2)
        .unwrap_or(without_ending);
    let mut letters = without_e.chars().rev();
    let is_doubled = without_e.len() > 3 && letters.next() == letters.next();
    without_e[..without_e.len() - usize::from(is_doubled)].to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::passages::sections;

    fn first(question: &str, page: &str) -> String {
        let passages = sections(Path::new("a.md"), page);
        let (best, _) = Question::read(question).unwrap().best(&passages);
        best.first()
            .map_or_else(String::new, |it| it.heading.clone())
    }

    #[test]
    fn forms_of_one_word_match_and_other_words_do_not() {
        for forms in [
            &["guide", "guides", "guided", "guiding"][..],
            &["stop", "stops", "stopped", "stopping"],
            &["merge", "merges", "merged", "merging"],
            &["retry", "retries"],
            &["call", "calls", "called"],
            &["miss", "missed", "missing"],
        ] {
            let stems: BTreeSet<String> = forms.iter().map(|form| stem(form)).collect();
            assert_eq!(stems.len(), 1, "{forms:?}: {stems:?}");
        }
        for (one, other) in [("status", "stats"), ("string", "str"), ("bus", "bu")] {
            assert_ne!(stem(one), stem(other));
        }
    }

    #[test]
    fn a_word_in_a_heading_weighs_more_than_the_same_word_often_in_a_body() {
        let page = format!(
            "# Often\n\n{}\n\n# The lantern\n\nLit.\n\n# Other\n\nx\n",
            "lantern ".repeat(50)
        );
        assert_eq!(first("Where is the lantern?", &page), "The lantern");
    }

    #[test]
    fn a_question_of_words_that_name_no_subject_is_no_question() {
        for empty in ["", "?", "What is it about?", "Why don't I do that"] {
            assert!(Question::read(empty).is_none(), "{empty}");
        }
        assert_eq!(
            first("what does a lantern do", "# What does it do\n\nIt is.\n"),
            ""
        );
    }
}
