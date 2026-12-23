use std::collections::BTreeSet;

use regex::Regex;

use crate::telling::Rules;

const FENCE: &str = "```";
const NUMBERED: &str = r"^(?<bold>\*\*)?\d+[.)]\s";
const HEADING: &str = r"^(?<level>#+)\s";
const BOLD: &str = r"^\*\*(?<said>[^*]+)\*\*(?<colon>:?)";
const BULLET: &str = r"^[-*]\s";
const MARKER: &str = r"^\s*(?:#+\s+)?(?:\*\*)?(?:(?:\d+[.)]|[-*])\s+)?";
const FOUND_RIGHT: &str = r"(?ix)^[*\#_\s]*(?:
    (?:what\ i\ )?(?:also\ )?checked
  | read,?\ (?:and\ found|with\ no)
  | (?:i\ read\ |by\ reading,\ )?the\ rest
  | everything\ else | nothing\ else | no\ other | i\ found\ no\ fault | not\ verified
)\b";
const SENTENCE_END: &str = r"[.!?][*_)\]]*\s+";
const WORD: &str = r"<(?:path|text|n)>|[\w']+";
const SAY_LITTLE: &str = "
a about above after again all already also always an and another any are as at away back be because
been before behind being below between both but by can cannot come could did do does done each
either else even ever every few for from get give go had has have he her here his how if in inside
instead into is it its itself just keep least less let like make many may me mine more most much
must my near need neither never no none nor not nothing now of off on once one only onto or other
our out over own per put rather same see shall she should since so some still such take than that
the their them then there these they this those though through to together too two three under until
up upon us very was way we well were what when where whether which while who whole whose why will
with within without would yet you your
add blocking bug case change code concrete example false file find finding fix function gain hold
introduce issue line look main method minor miss new old overview please point problem reason remove
review rust say section show small smaller state summary thing true unit use work wrong
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Claim {
    pub(crate) line: String,
    pub(crate) text: String,
    pub(crate) words: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Numbered { bold: bool },
    Heading { level: usize },
    Bold,
}

pub(crate) struct Reader {
    varies: Rules,
    numbered: Regex,
    heading: Regex,
    bold: Regex,
    bullet: Regex,
    marker: Regex,
    found_right: Regex,
    sentence_end: Regex,
    word: Regex,
    say_little: BTreeSet<String>,
}

impl Reader {
    pub(crate) fn new() -> Result<Reader, regex::Error> {
        Ok(Reader {
            varies: Rules::new()?,
            numbered: Regex::new(NUMBERED)?,
            heading: Regex::new(HEADING)?,
            bold: Regex::new(BOLD)?,
            bullet: Regex::new(BULLET)?,
            marker: Regex::new(MARKER)?,
            found_right: Regex::new(FOUND_RIGHT)?,
            sentence_end: Regex::new(SENTENCE_END)?,
            word: Regex::new(WORD)?,
            say_little: SAY_LITTLE.split_whitespace().map(stem).collect(),
        })
    }

    pub(crate) fn claims(&self, review: &str) -> Vec<Claim> {
        self.split(review)
            .iter()
            .filter_map(|finding| self.claim(finding))
            .collect()
    }

    fn split<'t>(&self, review: &'t str) -> Vec<Vec<&'t str>> {
        let lines = outside_code_blocks(review);
        let marks: Vec<Option<Mark>> = lines.iter().map(|line| self.mark(line)).collect();
        let starts: Vec<usize> = if let Some(first) = marks.iter().flatten().next() {
            positions(&marks, |mark| mark.as_ref() == Some(first))
        } else if lines.iter().any(|line| self.bullet.is_match(line)) {
            positions(&lines, |line| self.bullet.is_match(line))
        } else {
            (0..lines.len())
                .filter(|at| {
                    !lines[*at].trim().is_empty()
                        && at
                            .checked_sub(1)
                            .is_none_or(|before| lines[before].trim().is_empty())
                })
                .collect()
        };
        let Some(first) = starts.first() else {
            return Vec::new();
        };
        let end = (first + 1..lines.len())
            .find(|at| self.found_right.is_match(lines[*at]))
            .unwrap_or(lines.len());
        let ends = starts.iter().skip(1).copied().chain([end]);
        starts
            .iter()
            .zip(ends)
            .filter(|(start, _)| **start < end)
            .map(|(start, next)| lines[*start..next.min(end)].to_vec())
            .collect()
    }

    fn mark(&self, line: &str) -> Option<Mark> {
        if let Some(numbered) = self.numbered.captures(line) {
            return Some(Mark::Numbered {
                bold: numbered.name("bold").is_some(),
            });
        }
        let mark = if let Some(heading) = self.heading.captures(line) {
            Mark::Heading {
                level: heading["level"].len(),
            }
        } else {
            let bold = self.bold.captures(line)?;
            let is_a_label = !bold["colon"].is_empty() || bold["said"].trim_end().ends_with(':');
            if is_a_label {
                return None;
            }
            Mark::Bold
        };
        let normalized = self.varies.without_what_varies(line);
        (normalized != line || !self.words(&normalized).is_empty()).then_some(mark)
    }

    fn claim(&self, finding: &[&str]) -> Option<Claim> {
        let said = |line: &str| {
            let unmarked = self.marker.replace(line, "");
            self.varies.without_what_varies(&unmarked).to_lowercase()
        };
        let mut sentences = finding.iter().flat_map(|line| {
            let text = said(line);
            let sentences: Vec<String> = self
                .sentence_end
                .split(&text)
                .map(|sentence| tidy(&sentence.replace("**", "")))
                .collect();
            sentences.into_iter().map(move |sentence| (line, sentence))
        });
        let says_something = sentences.find_map(|(line, text)| {
            let words = self.words(&text);
            (!words.is_empty()).then(|| Claim {
                line: line.trim().to_owned(),
                text,
                words,
            })
        });
        says_something.or_else(|| {
            let line = finding.iter().find(|line| !line.trim().is_empty())?;
            Some(Claim {
                line: line.trim().to_owned(),
                text: tidy(&said(line)),
                words: BTreeSet::new(),
            })
        })
    }

    fn words(&self, normalized: &str) -> BTreeSet<String> {
        self.word
            .find_iter(&normalized.to_lowercase())
            .map(|word| word.as_str())
            .filter(|word| !word.starts_with('<') && is_a_plain_word(word))
            .map(stem)
            .filter(|word| !self.say_little.contains(word))
            .collect()
    }
}

fn outside_code_blocks(review: &str) -> Vec<&str> {
    let mut in_code = false;
    review
        .lines()
        .filter(|line| {
            let is_fence = line.trim_start().starts_with(FENCE);
            in_code ^= is_fence;
            !is_fence && !in_code
        })
        .collect()
}

fn positions<T>(items: &[T], wanted: impl Fn(&T) -> bool) -> Vec<usize> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| wanted(item))
        .map(|(at, _)| at)
        .collect()
}

fn tidy(sentence: &str) -> String {
    sentence
        .trim_matches(|c: char| c.is_whitespace() || "*_.:!?".contains(c))
        .to_owned()
}

fn is_a_plain_word(word: &str) -> bool {
    word.chars().count() > 1 && word.chars().all(|c| c.is_alphabetic() || c == '\'')
}

fn stem(word: &str) -> String {
    let mut word = word.split('\'').next().unwrap_or(word);
    for ending in ["ings", "ing", "ed", "es", "s"] {
        if let Some(rest) = word.strip_suffix(ending).filter(|rest| rest.len() > 2) {
            word = rest;
            break;
        }
    }
    if word.len() > 3 {
        word = word.strip_suffix('e').unwrap_or(word);
    }
    let mut stem: Vec<char> = word.chars().collect();
    if let [.., before, last] = stem.as_slice()
        && stem.len() > 3
        && before == last
    {
        stem.pop();
    }
    if let Some(last) = stem.last_mut()
        && *last == 'y'
    {
        *last = 'i';
    }
    stem.into_iter().collect()
}
