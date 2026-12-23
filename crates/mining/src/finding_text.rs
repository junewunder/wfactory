use std::collections::BTreeSet;

use regex::Regex;

use crate::telling::Rules;

const NUMBERED: &str = r"^(?:\*\*)?\d+\.(?:\*\*)?\s";
const BULLET: &str = r"^[-*]\s";
const HEADING: &str = r"^#+\s";
const MARKER: &str = r"^\s*(?:\*\*)?(?:(?:\d+\.|[-*])(?:\*\*)?\s+)?";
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

pub(crate) struct Reader {
    varies: Rules,
    numbered: Regex,
    bullet: Regex,
    heading: Regex,
    marker: Regex,
    sentence_end: Regex,
    word: Regex,
    say_little: BTreeSet<String>,
}

impl Reader {
    pub(crate) fn new() -> Result<Reader, regex::Error> {
        Ok(Reader {
            varies: Rules::new()?,
            numbered: Regex::new(NUMBERED)?,
            bullet: Regex::new(BULLET)?,
            heading: Regex::new(HEADING)?,
            marker: Regex::new(MARKER)?,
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
        let item = [&self.numbered, &self.bullet]
            .into_iter()
            .find(|item| review.lines().any(|line| item.is_match(line)));
        let mut findings: Vec<Vec<&str>> = Vec::new();
        let mut is_in_a_finding = false;
        for line in review.lines() {
            let is_blank = line.trim().is_empty();
            let starts = item.map_or(!is_blank && !is_in_a_finding, |item| item.is_match(line));
            if self.heading.is_match(line) || item.is_none() && is_blank {
                is_in_a_finding = false;
            } else if starts {
                is_in_a_finding = true;
                findings.push(vec![line]);
            } else if let Some(finding) = findings.last_mut().filter(|_| is_in_a_finding) {
                finding.push(line);
            }
        }
        findings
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
