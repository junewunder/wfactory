use std::collections::BTreeSet;

use regex::Regex;

use crate::telling::Rules;

const FENCE: &str = "```";
const NUMBERED: &str = r"^(?<bold>\*\*)?\d+[.)]\s";
const HEADING: &str = r"^(?<level>#+)\s";
const BOLD: &str = r"^\*\*(?<said>[^*]+)\*\*(?<colon>:?)";
const BULLET: &str = r"^[-*]\s";
const MARKER: &str = r"^\s*(?:#+\s+)?(?:\*\*)?(?:(?:\d+[.)]|[-*])\s+)?";
const NUMBERS_A_FINDING: &str = r"^[*#\s]*(?:\w+\s+)?\d+(?:[.):]|[*#\s]*$)";
const SPEAKS_OF_WHAT_WAS_READ: &str = r"(?ix)^(?:\#+\s+)?[*_]*(?:by\ reading,\ )?(?:
    (?:what\ i\ )?(?:also\ )?(?:checked|read)
  | i\ (?:checked|read)\ the\ rest
  | the\ rest(?:\ of\ (?:it|what\ i\ read|the\ (?:change|code|diff|work)))?
  | everything\ else | nothing\ else | no\ other | no\ (?:problem|fault|finding)s? | i\ found\ no
)\b";
const FINDS_IT_RIGHT: &str = r"(?ix)
    \b(?:and|found|is|are|looks?|seems?)\ (?:all\ )?(?:right|sound|fine|correct|good)\b
  | \bholds?\ up(?:\ (?:on|by)\b|\s*(?:[.,;:()*]|$))
  | \bno\ (?:other\ |further\ )?(?:problem|fault|finding|issue)s?
      (?:\ (?:(?:was|were)\ )?found\b|\ (?:with|in)\b|\s*(?:[.,;:()*]|$))
  | \bno\ (?:other\ |further\ )?(?:change|fix)(?:es|s)?\ (?:(?:is|was)\ )?(?:needed|asked)\b
  | \bnothing\ (?:else\ )?(?:found|to\ (?:change|fix))\b
";
const NAMES_WHAT_WAS_READ: &str = r"(?ix)^(?:\#+\s+)?[*_]*(?:
    what\ i\ (?:also\ )?checked\b.*
  | (?:also\ )?checked | the\ rest | everything\ else | not\ verified
)[*_:.\s]*$";
const TAKES_IT_BACK: &str = r"(?i)\b(?:but|except|however|if|unless|until|when)\b";
const VERBS_OF_A_STATEMENT: &str = "is are was were has have had do does did can cannot never no";
const SAY_WHETHER_IT_LANDS: &str = "
accept address approve blocker critical high land low major medium merge nit priority ready reject
request require resolve severity verdict
";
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoundRight {
    Statement,
    Section { level: Option<usize> },
}

pub(crate) struct Reader {
    varies: Rules,
    numbered: Regex,
    heading: Regex,
    bold: Regex,
    bullet: Regex,
    marker: Regex,
    numbers_a_finding: Regex,
    speaks_of_what_was_read: Regex,
    finds_it_right: Regex,
    names_what_was_read: Regex,
    takes_it_back: Regex,
    sentence_end: Regex,
    word: Regex,
    say_little: BTreeSet<String>,
    say_whether_it_lands: BTreeSet<String>,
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
            numbers_a_finding: Regex::new(NUMBERS_A_FINDING)?,
            speaks_of_what_was_read: Regex::new(SPEAKS_OF_WHAT_WAS_READ)?,
            finds_it_right: Regex::new(FINDS_IT_RIGHT)?,
            names_what_was_read: Regex::new(NAMES_WHAT_WAS_READ)?,
            takes_it_back: Regex::new(TAKES_IT_BACK)?,
            sentence_end: Regex::new(SENTENCE_END)?,
            word: Regex::new(WORD)?,
            say_little: SAY_LITTLE.split_whitespace().map(stem).collect(),
            say_whether_it_lands: SAY_WHETHER_IT_LANDS.split_whitespace().map(stem).collect(),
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
        let findings = self.split_at_marks(&self.without_what_was_found_right(&lines));
        if findings.is_empty() {
            return self.split_at_marks(&lines);
        }
        findings
    }

    fn split_at_marks<'t>(&self, lines: &[&'t str]) -> Vec<Vec<&'t str>> {
        let marks: Vec<Option<Mark>> = (0..lines.len())
            .map(|at| {
                self.mark(lines[at])
                    .filter(|_| !self.is_a_section_name(lines, at))
            })
            .collect();
        let starts: Vec<usize> = if let Some(first) = marks.iter().flatten().next() {
            positions(&marks, |mark| mark.as_ref() == Some(first))
        } else if lines.iter().any(|line| self.bullet.is_match(line)) {
            positions(lines, |line| self.bullet.is_match(line))
        } else {
            let is_between = |at: usize| {
                lines[at].trim().is_empty()
                    || self.mark(lines[at]).is_some() && self.is_a_section_name(lines, at)
            };
            (0..lines.len())
                .filter(|at| !is_between(*at) && at.checked_sub(1).is_none_or(is_between))
                .collect()
        };
        let ends = starts.iter().skip(1).copied().chain([lines.len()]);
        starts
            .iter()
            .zip(ends)
            .map(|(start, end)| lines[*start..end].to_vec())
            .collect()
    }

    fn without_what_was_found_right<'t>(&self, lines: &[&'t str]) -> Vec<&'t str> {
        let mut inside = None;
        lines
            .iter()
            .enumerate()
            .map(|(at, line)| {
                inside = inside
                    .filter(|opened| !self.ends(*opened, line))
                    .or_else(|| self.opens_what_was_found_right(lines, at));
                if inside.is_some() { "" } else { *line }
            })
            .collect()
    }

    fn opens_what_was_found_right(&self, lines: &[&str], at: usize) -> Option<FoundRight> {
        let line = lines[at];
        let says_so = self.names_what_was_read.is_match(line)
            || self.speaks_of_what_was_read.is_match(line)
                && self.finds_it_right.is_match(line)
                && !self.takes_it_back.is_match(line);
        if !says_so {
            return None;
        }
        let level = match self.mark(line) {
            Some(Mark::Heading { level }) => Some(level),
            _ => None,
        };
        let is_above_a_list = lines[at + 1..]
            .iter()
            .find(|line| !line.trim().is_empty())
            .is_some_and(|next| self.bullet.is_match(next));
        let introduces = line.trim_end_matches(['*', '_', ' ']).ends_with(':')
            || self.mark(line).is_some()
            || is_above_a_list;
        let opens_a_paragraph = at
            .checked_sub(1)
            .is_none_or(|before| lines[before].trim().is_empty());
        if introduces {
            Some(FoundRight::Section { level })
        } else {
            opens_a_paragraph.then_some(FoundRight::Statement)
        }
    }

    fn ends(&self, opened: FoundRight, line: &str) -> bool {
        match (opened, self.mark(line)) {
            (FoundRight::Statement, mark) => mark.is_some() || line.trim().is_empty(),
            (FoundRight::Section { level }, Some(Mark::Heading { level: next })) => {
                level.is_none_or(|level| next <= level)
            }
            (FoundRight::Section { level: None }, Some(Mark::Bold)) => self
                .words(&self.varies.without_what_varies(line))
                .is_empty(),
            (FoundRight::Section { .. }, _) => false,
        }
    }

    fn mark(&self, line: &str) -> Option<Mark> {
        if let Some(numbered) = self.numbered.captures(line) {
            return Some(Mark::Numbered {
                bold: numbered.name("bold").is_some(),
            });
        }
        if let Some(heading) = self.heading.captures(line) {
            return Some(Mark::Heading {
                level: heading["level"].len(),
            });
        }
        let bold = self.bold.captures(line)?;
        let is_a_label = !bold["colon"].is_empty() || bold["said"].trim_end().ends_with(':');
        (!is_a_label).then_some(Mark::Bold)
    }

    fn is_a_section_name(&self, lines: &[&str], at: usize) -> bool {
        let line = lines[at];
        if self.numbers_a_finding.is_match(line) {
            return false;
        }
        if self.says_nothing_of_a_finding(line) {
            return true;
        }
        let below = lines[at + 1..]
            .iter()
            .find(|line| !line.trim().is_empty() && !self.says_nothing_of_a_finding(line));
        let is_above_findings =
            below.is_some_and(|below| match (self.mark(line), self.mark(below)) {
                (_, Some(Mark::Numbered { .. })) => true,
                (Some(Mark::Heading { level }), Some(Mark::Heading { level: next })) => {
                    next > level
                }
                (Some(Mark::Heading { .. }), Some(Mark::Bold)) => true,
                _ => false,
            });
        let normalized = self.varies.without_what_varies(line);
        let says_whether_it_lands = normalized == line
            && self
                .words(&normalized)
                .is_subset(&self.say_whether_it_lands);
        let is_a_statement = self.is_a_statement(&normalized);
        let ends_a_sentence = line.trim_end_matches(['*', '_', ' ']).ends_with('.');
        says_whether_it_lands && (is_above_findings || !is_a_statement)
            || is_above_findings && !is_a_statement && !ends_a_sentence
    }

    fn says_nothing_of_a_finding(&self, line: &str) -> bool {
        let is_a_name = matches!(self.mark(line), Some(Mark::Heading { .. } | Mark::Bold));
        let normalized = self.varies.without_what_varies(line);
        is_a_name
            && normalized == line
            && (self.words(line).is_empty() || self.word.find_iter(line).count() == 1)
    }

    fn is_a_statement(&self, normalized: &str) -> bool {
        self.word
            .find_iter(&normalized.to_lowercase())
            .map(|word| word.as_str())
            .any(|word| {
                word.ends_with("n't")
                    || VERBS_OF_A_STATEMENT
                        .split_whitespace()
                        .any(|verb| verb == word)
            })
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
