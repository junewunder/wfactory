use std::cmp::Reverse;
use std::collections::BTreeSet;

use crate::Record;
use crate::record::folded;

const SHORTEST_PART_OF_A_WORD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub record: Record,
    pub matched: Matched,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Matched {
    Name(String),
    FormerName(String),
    Question(String),
    Finding(String),
    EarlierFinding(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    is_the_whole_name: bool,
    words_in_the_record: usize,
    words_in_the_text: usize,
    place: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    EarlierFinding,
    Finding,
    Question,
    FormerName,
    Name,
}

struct Search {
    whole: String,
    words: BTreeSet<String>,
}

pub(crate) fn find(records: Vec<Record>, words: &str) -> Vec<Found> {
    let search = Search::of(words);
    let mut found: Vec<(Rank, Found)> = records
        .into_iter()
        .filter_map(|record| {
            let (rank, matched) = search.best_in(&record)?;
            Some((rank, Found { record, matched }))
        })
        .collect();
    found.sort_by_key(|(rank, found)| (Reverse(*rank), found.record.id));
    found.into_iter().map(|(_, found)| found).collect()
}

impl Search {
    fn of(words: &str) -> Search {
        let whole = folded(words);
        let words = split(&whole).map(str::to_owned).collect();
        Search { whole, words }
    }

    fn best_in(&self, record: &Record) -> Option<(Rank, Matched)> {
        let texts: Vec<(Matched, BTreeSet<&str>)> = texts(record)
            .map(|text| {
                let words = self.words_in(text.text());
                (text, words)
            })
            .collect();
        let in_the_record: BTreeSet<&str> =
            texts.iter().flat_map(|(_, words)| words).copied().collect();
        texts
            .into_iter()
            .map(|(text, words)| {
                let place = text.place();
                let rank = Rank {
                    is_the_whole_name: place >= Place::FormerName
                        && folded(text.text()) == self.whole,
                    words_in_the_record: in_the_record.len(),
                    words_in_the_text: words.len(),
                    place,
                };
                (rank, text)
            })
            .filter(|(rank, _)| rank.is_the_whole_name || rank.words_in_the_text > 0)
            .max_by_key(|(rank, _)| *rank)
    }

    fn words_in(&self, text: &str) -> BTreeSet<&str> {
        let text = folded(text);
        self.words
            .iter()
            .map(String::as_str)
            .filter(|word| {
                if word.chars().count() < SHORTEST_PART_OF_A_WORD {
                    split(&text).any(|whole| whole == *word)
                } else {
                    text.contains(word)
                }
            })
            .collect()
    }
}

fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn texts(record: &Record) -> impl Iterator<Item = Matched> {
    let former = record.former_names.iter().cloned().map(Matched::FormerName);
    let earlier = record
        .earlier_closings
        .iter()
        .flat_map(|closing| &closing.learned);
    std::iter::once(Matched::Name(record.name.clone()))
        .chain(former)
        .chain(std::iter::once(Matched::Question(record.question.clone())))
        .chain(record.learned.iter().cloned().map(Matched::Finding))
        .chain(earlier.cloned().map(Matched::EarlierFinding))
}

impl Matched {
    pub fn text(&self) -> &str {
        match self {
            Matched::Name(text)
            | Matched::FormerName(text)
            | Matched::Question(text)
            | Matched::Finding(text)
            | Matched::EarlierFinding(text) => text,
        }
    }

    fn place(&self) -> Place {
        match self {
            Matched::Name(_) => Place::Name,
            Matched::FormerName(_) => Place::FormerName,
            Matched::Question(_) => Place::Question,
            Matched::Finding(_) => Place::Finding,
            Matched::EarlierFinding(_) => Place::EarlierFinding,
        }
    }
}
