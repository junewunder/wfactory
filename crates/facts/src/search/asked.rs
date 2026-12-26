use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::{NamedIssue, issues_named_in};
use serde::Serialize;

use super::commits::{Commit, Repository};
use super::indexed::Indexed;
use crate::kept::Worked;

const SHORTEST_COMMIT: usize = 4;
const LETTERS_OF_A_COMMIT: usize = 10;
const LONGEST_LINE: usize = 160;
const SHOWN_BEFORE_THE_MATCH: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Typed,
    Unit,
    File,
    Commit,
    Said,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Weight {
    Said,
    Made,
    Asked,
}

impl Place {
    fn weight(self) -> Weight {
        match self {
            Place::Typed | Place::Unit => Weight::Asked,
            Place::File | Place::Commit => Weight::Made,
            Place::Said => Weight::Said,
        }
    }

    pub fn in_words(self) -> &'static str {
        match self {
            Place::Typed => "typed by the person",
            Place::Unit => "the unit it worked",
            Place::File => "a file it changed",
            Place::Commit => "a commit it made",
            Place::Said => "said by the agent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Matched {
    #[serde(rename = "where")]
    pub place: Place,
    pub line: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    matched: usize,
    asked: usize,
    made: usize,
    last: Option<Timestamp>,
}

#[derive(Debug, Clone, Default)]
pub struct Wanted<'a> {
    pub words: Vec<&'a str>,
    pub file: Option<&'a str>,
    pub commit: Option<&'a str>,
    pub issue: Option<&'a str>,
}

struct Issue {
    named: NamedIssue,
    here: Option<String>,
}

pub struct Asked {
    words: Vec<String>,
    file: Option<PathBuf>,
    commit: Option<String>,
    issue: Option<Issue>,
}

fn file_asked_for(file: &str, root: &Path) -> anyhow::Result<PathBuf> {
    let file = Path::new(file);
    let real = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let below = [root.canonicalize().ok().as_deref(), Some(root)]
        .into_iter()
        .flatten()
        .find_map(|root| real.strip_prefix(root).ok())
        .map(Path::to_path_buf);
    let file: PathBuf = below
        .unwrap_or_else(|| file.to_path_buf())
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect();
    anyhow::ensure!(
        file.file_name().is_some(),
        "--file needs the name of a file, such as src/lib.rs"
    );
    Ok(file)
}

fn commit_asked_for(commit: &str, repository: &Repository<'_>) -> anyhow::Result<String> {
    if let Some(id) = repository.whole_id(commit) {
        return Ok(id);
    }
    let is_an_id =
        commit.len() >= SHORTEST_COMMIT && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    anyhow::ensure!(
        is_an_id,
        "{commit:?} names no commit of this repository: give the id of one, or its first {SHORTEST_COMMIT} letters or more"
    );
    Ok(commit.to_ascii_lowercase())
}

impl Issue {
    fn asked_for(issue: &str, root: &Path) -> anyhow::Result<Issue> {
        let issue = issue.trim();
        let is_a_number = !issue.is_empty() && issue.bytes().all(|byte| byte.is_ascii_digit());
        let spelled = match is_a_number {
            true => format!("#{issue}"),
            false => issue.to_owned(),
        };
        let named = issues_named_in(&spelled)
            .into_iter()
            .next()
            .with_context(|| {
                format!("{issue:?} names no issue: write 12, OWNER/REPO#12 or its address")
            })?;
        Ok(Issue {
            named,
            here: lane::github_repository(root).ok(),
        })
    }

    fn is(&self, other: &NamedIssue) -> bool {
        let is_here = |issue: &NamedIssue| issue.is_in(self.here.as_deref().unwrap_or_default());
        other == &self.named
            || (other.number == self.named.number && is_here(other) && is_here(&self.named))
    }

    fn line_that_names_it<'t>(&self, text: &'t str) -> Option<&'t str> {
        let number = self.named.number.to_string();
        if !text.contains(&number) || !issues_named_in(text).iter().any(|named| self.is(named)) {
            return None;
        }
        text.lines()
            .find(|line| issues_named_in(line).iter().any(|named| self.is(named)))
            .or_else(|| text.lines().find(|line| line.contains(&number)))
    }

    fn named_in(
        &self,
        place: Place,
        mut texts: impl Iterator<Item = String>,
    ) -> Option<(Place, String)> {
        texts.find_map(|text| Some((place, self.line_that_names_it(&text)?.to_owned())))
    }

    fn is_of(&self, unit: &Worked) -> bool {
        unit.key
            .as_deref()
            .and_then(lane::issue_of_key)
            .is_some_and(|issue| {
                issues_named_in(&format!("{}#{}", issue.repo, issue.number))
                    .iter()
                    .any(|named| self.is(named))
            })
    }
}

fn on_one_line(text: &str) -> String {
    text.split(|letter: char| letter.is_whitespace() || letter.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn cut_to(line: &str, from: usize, longest: usize) -> String {
    let line = on_one_line(line);
    let letters = line.chars().count();
    if letters <= longest {
        return line;
    }
    let from = from
        .saturating_sub(SHOWN_BEFORE_THE_MATCH)
        .min(letters - longest);
    let shown: String = line.chars().skip(from).take(longest).collect();
    let before = if from > 0 { "…" } else { "" };
    let after = if from + longest < letters { "…" } else { "" };
    format!("{before}{shown}{after}")
}

fn goes_on_a_word(before: char) -> bool {
    before.is_numeric() || before.is_lowercase() || before.is_uppercase()
}

fn where_a_word_begins_with(asked: &str, line: &str) -> Option<usize> {
    let may_be_inside_a_word = asked.starts_with(goes_on_a_word);
    line.match_indices(asked).map(|(at, _)| at).find(|at| {
        !may_be_inside_a_word || !line[..*at].chars().next_back().is_some_and(goes_on_a_word)
    })
}

fn line_of(commit: &Commit) -> String {
    let id: String = commit.id.chars().take(LETTERS_OF_A_COMMIT).collect();
    format!("{id} {}", commit.subject)
}

struct ByWords {
    best_of_each: Vec<Option<Weight>>,
    best_line: Option<((usize, Weight), Matched)>,
}

impl ByWords {
    fn look_at(&mut self, words: &[String], place: Place, text: &str) {
        for line in text.lines() {
            let line = on_one_line(line);
            let lowercase = line.to_lowercase();
            let mut matched = 0;
            let mut begins = usize::MAX;
            for (word, best) in words.iter().zip(&mut self.best_of_each) {
                if let Some(at) = where_a_word_begins_with(word, &lowercase) {
                    matched += 1;
                    begins = begins.min(at);
                    *best = (*best).max(Some(place.weight()));
                }
            }
            let worth = (matched, place.weight());
            let is_better = self
                .best_line
                .as_ref()
                .is_none_or(|(known, _)| worth > *known);
            if matched > 0 && is_better {
                let from = lowercase[..begins].chars().count();
                let line = cut_to(&line, from, LONGEST_LINE);
                self.best_line = Some((worth, Matched { place, line }));
            }
        }
    }
}

impl Asked {
    pub fn of(wanted: &Wanted<'_>, root: &Path) -> anyhow::Result<Asked> {
        let mut words: Vec<String> = Vec::new();
        for word in wanted.words.iter().flat_map(|word| word.split_whitespace()) {
            let word = word.to_lowercase();
            if !words.contains(&word) {
                words.push(word);
            }
        }
        let repository = Repository::at(root);
        let asked = Asked {
            words,
            file: wanted
                .file
                .map(|file| file_asked_for(file, root))
                .transpose()?,
            commit: wanted
                .commit
                .map(|commit| commit_asked_for(commit, &repository))
                .transpose()?,
            issue: wanted
                .issue
                .map(|issue| Issue::asked_for(issue, root))
                .transpose()?,
        };
        anyhow::ensure!(
            !asked.words.is_empty()
                || asked.file.is_some()
                || asked.commit.is_some()
                || asked.issue.is_some(),
            "nothing to look for: give words, a file, a commit or an issue"
        );
        Ok(asked)
    }

    fn file_in(&self, indexed: &Indexed) -> Option<Option<Matched>> {
        let Some(asked) = &self.file else {
            return Some(None);
        };
        let file = indexed
            .files
            .iter()
            .find(|file| Path::new(file).ends_with(asked))?;
        Some(Some(Matched {
            place: Place::File,
            line: on_one_line(file),
        }))
    }

    fn commit_in(&self, indexed: &Indexed) -> Option<Option<Matched>> {
        let Some(asked) = &self.commit else {
            return Some(None);
        };
        let made = indexed
            .commits
            .iter()
            .find(|made| made.id.starts_with(asked) || asked.starts_with(&made.id))?;
        Some(Some(Matched {
            place: Place::Commit,
            line: cut_to(&line_of(made), 0, LONGEST_LINE),
        }))
    }

    fn issue_in(&self, indexed: &Indexed, units: &[Worked]) -> Option<Option<Matched>> {
        let Some(asked) = &self.issue else {
            return Some(None);
        };
        let of_a_unit = || {
            let unit = units.iter().find(|unit| asked.is_of(unit))?;
            Some((Place::Unit, unit.title.clone()))
        };
        let in_a_subject = || {
            let mut commits = indexed.commits.iter();
            let made = commits.find(|made| asked.line_that_names_it(&made.subject).is_some())?;
            Some((Place::Commit, line_of(made)))
        };
        let (place, line) = asked
            .named_in(Place::Typed, indexed.typed.iter().cloned())
            .or_else(of_a_unit)
            .or_else(in_a_subject)
            .or_else(|| asked.named_in(Place::Said, indexed.said().cloned()))?;
        Some(Some(Matched {
            place,
            line: cut_to(&line, 0, LONGEST_LINE),
        }))
    }

    fn words_in(&self, indexed: &Indexed) -> ByWords {
        let mut found = ByWords {
            best_of_each: vec![None; self.words.len()],
            best_line: None,
        };
        if self.words.is_empty() {
            return found;
        }
        for typed in &indexed.typed {
            found.look_at(&self.words, Place::Typed, typed);
        }
        for file in &indexed.files {
            found.look_at(&self.words, Place::File, file);
        }
        for commit in &indexed.commits {
            found.look_at(&self.words, Place::Commit, &line_of(commit));
        }
        for said in indexed.said() {
            found.look_at(&self.words, Place::Said, said);
        }
        found
    }

    pub fn look_in(&self, indexed: &Indexed, units: &[Worked]) -> Option<(Rank, Vec<Matched>)> {
        let named = [
            self.file_in(indexed)?,
            self.commit_in(indexed)?,
            self.issue_in(indexed, units)?,
        ];
        let by_words = self.words_in(indexed);
        if !self.words.is_empty() && by_words.best_line.is_none() {
            return None;
        }
        let weights: Vec<Weight> = by_words
            .best_of_each
            .into_iter()
            .flatten()
            .chain(named.iter().flatten().map(|matched| matched.place.weight()))
            .collect();
        let of = |weight: Weight| weights.iter().filter(|other| **other == weight).count();
        let rank = Rank {
            matched: weights.len(),
            asked: of(Weight::Asked),
            made: of(Weight::Made),
            last: indexed.last,
        };
        let matched = by_words
            .best_line
            .map(|(_, matched)| matched)
            .into_iter()
            .chain(named.into_iter().flatten())
            .collect();
        Some((rank, matched))
    }
}

#[cfg(test)]
mod tests {
    use super::{cut_to, where_a_word_begins_with};

    #[test]
    fn a_word_is_found_where_one_begins_and_not_inside_another() {
        for (asked, line, at) in [
            ("greet", "a greeting", Some(2)),
            ("eet", "a greeting", None),
            ("output", "lane_output.rs", Some(5)),
            ("--file", "x--file", Some(1)),
            ("検索", "全文検索", Some(6)),
        ] {
            assert_eq!(where_a_word_begins_with(asked, line), at, "{asked}");
        }
    }

    #[test]
    fn a_long_line_is_cut_around_what_matched() {
        let line = format!("{}needle{}", "a ".repeat(200), " z".repeat(200));
        let shown = cut_to(&line, 400, 100);
        assert!(shown.contains("needle"), "{shown}");
        assert!(shown.starts_with('…') && shown.ends_with('…'), "{shown}");
        assert_eq!(shown.chars().count(), 102);
        assert_eq!(cut_to("short\n one", 3, 100), "short one");
    }
}
