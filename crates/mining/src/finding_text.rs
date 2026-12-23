use std::collections::BTreeSet;

use regex::Regex;

use crate::telling::Rules;

const FENCE: &str = "```";
const DEPTH_OF_BOLD: usize = 7;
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
const NAMES_A_PART_OF_A_FINDING: &str = r"(?ix)^\s*(?:\#+\s+)?(?:[-*]\s+)?[*_]*(?:
    where | why | how | files? | lines? | location | impact | effect | consequence | risk | severity
  | (?:root\ )?cause | reason | evidence | proof | (?:for\ )?example | (?:failure\ )?scenario
  | expected | actual | steps | repro(?:duction)? | to\ reproduce | remedy
  | (?:(?:suggested|proposed|possible)\ )?fix | suggestion
  | what\ (?:is\ needed | follows | (?:to|should|has\ to|must)\ (?:change|do))
)(?:[*_]*:|[*_.\s]*$)";
const OPENS_THE_PARTS_OF_A_FINDING: &str = r"(?i)^[-*]\s+[*_]*(?:problem|issue|what)[*_]*:";
const TELLS_OF_THE_REVIEW: &str = r"(?ix)^[\#*_\s]*(?:
    (?:what|how)\ i\ (?:ran|did|read|tested|reviewed)\b.*
  | background | context | scope | verification | method
)[*_:.\s]*$";
const GIVES_THE_VERDICT: &str = r"(?ix)
    ^[\#*_\s]*(?:summary|overview|conclusion|verdict|approved?|accept(?:ed)?|reject(?:ed)?)\b
  | \b(?:not|is)\ (?:yet\ )?ready\b
  | \brequest(?:s|ed|ing)?\ changes\b
  | \bchanges?\ (?:are\ |is\ )?requested\b
";
const ONLY_ANNOUNCES_FINDINGS: &str = r"(?i)^[#*_\s]*(?:(?:\w+\s+)?(?:findings?|problems?|issues?|points?)|(?:code )?review\b.*)[*_:.\s]*$";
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
    Section {
        level: Option<usize>,
        has_bold_items: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    SectionName(Mark),
    Finding(Mark),
}

impl Line {
    fn mark(self) -> Mark {
        match self {
            Line::SectionName(mark) | Line::Finding(mark) => mark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lead {
    name: Option<usize>,
    from: usize,
}

#[derive(Debug, Default)]
struct Split<'t> {
    findings: Vec<Vec<&'t str>>,
    introductions: Vec<Vec<&'t str>>,
}

impl Mark {
    fn depth(self) -> usize {
        match self {
            Mark::Heading { level } => level,
            Mark::Bold => DEPTH_OF_BOLD,
            Mark::Numbered { .. } => DEPTH_OF_BOLD + 1,
        }
    }

    fn is_heading(self) -> bool {
        matches!(self, Mark::Heading { .. })
    }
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
    names_a_part_of_a_finding: Regex,
    opens_the_parts_of_a_finding: Regex,
    tells_of_the_review: Regex,
    gives_the_verdict: Regex,
    only_announces_findings: Regex,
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
            names_a_part_of_a_finding: Regex::new(NAMES_A_PART_OF_A_FINDING)?,
            opens_the_parts_of_a_finding: Regex::new(OPENS_THE_PARTS_OF_A_FINDING)?,
            tells_of_the_review: Regex::new(TELLS_OF_THE_REVIEW)?,
            gives_the_verdict: Regex::new(GIVES_THE_VERDICT)?,
            only_announces_findings: Regex::new(ONLY_ANNOUNCES_FINDINGS)?,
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
        let whole = || {
            let has_text = lines.iter().any(|line| !line.trim().is_empty());
            has_text.then(|| lines.clone()).into_iter().collect()
        };
        [&self.without_what_was_found_right(&lines), &lines]
            .into_iter()
            .map(|lines| self.split_by_section(lines))
            .find(|findings| !findings.is_empty())
            .unwrap_or_else(whole)
    }

    fn split_by_section<'t>(&self, lines: &[&'t str]) -> Vec<Vec<&'t str>> {
        let kinds: Vec<Option<Line>> = (0..lines.len()).map(|at| self.kind(lines, at)).collect();
        let mut split = Split::default();
        let mut lead = Some(Lead {
            name: None,
            from: 0,
        });
        let mut finding: Option<(usize, Mark)> = None;
        for (at, kind) in kinds.iter().enumerate() {
            let Some(kind) = *kind else { continue };
            let mark = kind.mark();
            let is_inside_the_finding = finding.is_some_and(|(start, first)| match kind {
                Line::SectionName(_) => mark.depth() > first.depth() || at == start + 1,
                Line::Finding(_) => {
                    mark != first && !(mark.is_heading() && mark.depth() < first.depth())
                }
            });
            if is_inside_the_finding {
                continue;
            }
            if let Some(lead) = lead.take() {
                self.split_lead(lines, lead, Some((at, kind)), &mut split);
            }
            if let Some((start, _)) = finding.take() {
                split.findings.push(lines[start..at].to_vec());
            }
            match kind {
                Line::SectionName(_) => {
                    lead = Some(Lead {
                        name: Some(at),
                        from: at + 1,
                    });
                }
                Line::Finding(_) => finding = Some((at, mark)),
            }
        }
        if let Some(lead) = lead {
            self.split_lead(lines, lead, None, &mut split);
        }
        if let Some((start, _)) = finding {
            split.findings.push(lines[start..].to_vec());
        }
        if split.findings.is_empty() {
            return split.introductions;
        }
        split.findings
    }

    fn split_lead<'t>(
        &self,
        lines: &[&'t str],
        lead: Lead,
        next: Option<(usize, Line)>,
        split: &mut Split<'t>,
    ) {
        let end = next.map_or(lines.len(), |(at, _)| at);
        let text = &lines[lead.from..end];
        let is_a_part = |line: &str| self.names_a_part_of_a_finding.is_match(line);
        let bullets = positions(text, |line| self.bullet.is_match(line) && !is_a_part(line));
        let is_a_list = !bullets.is_empty();
        let starts = if is_a_list {
            bullets
        } else {
            let mut paragraphs = positions(text, |line| !line.trim().is_empty());
            let first = paragraphs.first().copied();
            paragraphs.retain(|at| {
                Some(*at) == first || text[at - 1].trim().is_empty() && !is_a_part(text[*at])
            });
            paragraphs
        };
        let ends = starts.iter().skip(1).copied().chain([text.len()]);
        let pieces = starts
            .iter()
            .zip(ends)
            .map(|(start, end)| text[*start..end].to_vec());
        if self.only_introduces(lines, lead, next, is_a_list) {
            split.introductions.extend(pieces);
        } else {
            split.findings.extend(pieces);
        }
    }

    fn only_introduces(
        &self,
        lines: &[&str],
        lead: Lead,
        next: Option<(usize, Line)>,
        is_a_list: bool,
    ) -> bool {
        let gives_the_verdict = |at: usize| self.gives_the_verdict.is_match(lines[at]);
        let only_announces = |at: usize| self.only_announces_findings.is_match(lines[at]);
        let Some(name) = lead.name else {
            let is_closed_by_a_topic = next.is_none_or(|(at, kind)| {
                matches!(kind, Line::SectionName(_))
                    && !gives_the_verdict(at)
                    && !only_announces(at)
            });
            return !(is_a_list && is_closed_by_a_topic);
        };
        let named = self.mark(lines[name]);
        let is_above_what_it_holds = next.is_some_and(|(_, kind)| {
            named.is_some_and(|named| kind.mark().depth() > named.depth())
                || kind == Line::Finding(Mark::Bold) && named == Some(Mark::Bold)
        });
        let is_above_a_number = next.is_some_and(|(at, kind)| {
            matches!(kind.mark(), Mark::Numbered { .. })
                || self.numbers_a_finding.is_match(lines[at])
        });
        if self.tells_of_the_review.is_match(lines[name])
            || is_above_a_number && (is_above_what_it_holds || only_announces(name))
        {
            return true;
        }
        let is_a_title = named == Some(Mark::Heading { level: 1 });
        !is_a_list
            && (gives_the_verdict(name)
                || is_above_what_it_holds && (is_a_title || only_announces(name)))
    }

    fn kind(&self, lines: &[&str], at: usize) -> Option<Line> {
        let mark = self.mark(lines[at])?;
        Some(if self.is_a_section_name(lines, at) {
            Line::SectionName(mark)
        } else {
            Line::Finding(mark)
        })
    }

    fn without_what_was_found_right<'t>(&self, lines: &[&'t str]) -> Vec<&'t str> {
        let mut inside = None;
        lines
            .iter()
            .enumerate()
            .map(|(at, line)| {
                inside = inside
                    .filter(|opened| !self.ends(*opened, lines, at))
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
        let next = lines[at + 1..].iter().find(|line| !line.trim().is_empty());
        let is_above_a_list = next.is_some_and(|next| self.bullet.is_match(next));
        let has_bold_items = next.is_some_and(|next| self.is_bold(next));
        let introduces = line.trim_end_matches(['*', '_', ' ']).ends_with(':')
            || self.mark(line).is_some()
            || is_above_a_list;
        let opens_a_paragraph = at
            .checked_sub(1)
            .is_none_or(|before| lines[before].trim().is_empty());
        if introduces {
            Some(FoundRight::Section {
                level,
                has_bold_items,
            })
        } else {
            opens_a_paragraph.then_some(FoundRight::Statement)
        }
    }

    fn ends(&self, opened: FoundRight, lines: &[&str], at: usize) -> bool {
        let line = lines[at];
        let FoundRight::Section {
            level,
            has_bold_items,
        } = opened
        else {
            return self.mark(line).is_some() || line.trim().is_empty();
        };
        if let Some(Mark::Heading { level: next }) = self.mark(line) {
            return level.is_none_or(|level| next <= level);
        }
        let opens_the_findings =
            self.says_whether_it_lands(line) && self.is_a_section_name(lines, at);
        self.is_bold(line) && (opens_the_findings || level.is_none() && !has_bold_items)
    }

    fn is_bold(&self, line: &str) -> bool {
        matches!(
            self.mark(line),
            Some(Mark::Bold | Mark::Numbered { bold: true })
        )
    }

    fn mark(&self, line: &str) -> Option<Mark> {
        if self.names_a_part_of_a_finding.is_match(line) {
            return None;
        }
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
        let Some(mark @ (Mark::Heading { .. } | Mark::Bold)) = self.mark(line) else {
            return false;
        };
        if self.numbers_a_finding.is_match(line) {
            return false;
        }
        if self.tells_of_the_review.is_match(line) {
            return true;
        }
        let says_whether_it_lands = self.says_whether_it_lands(line);
        let is_marked = |line: &str| self.mark(line).is_some() || self.bullet.is_match(line);
        let mut below = lines[at + 1..]
            .iter()
            .filter(|line| !line.trim().is_empty() && !self.says_nothing_of_a_finding(line));
        let below = if says_whether_it_lands {
            below.find(|line| is_marked(line))
        } else {
            below.next()
        };
        let is_above_the_parts_of_a_finding = below.is_some_and(|below| {
            self.bullet.is_match(below)
                && (self.names_a_part_of_a_finding.is_match(below)
                    || self.opens_the_parts_of_a_finding.is_match(below))
        });
        if self.says_nothing_of_a_finding(line) {
            return says_whether_it_lands || !is_above_the_parts_of_a_finding;
        }
        let is_above_findings = below.is_some_and(|below| match self.mark(below) {
            Some(Mark::Numbered { .. }) => true,
            Some(next) => mark.is_heading() && next.depth() > mark.depth(),
            None => self.bullet.is_match(below) && !is_above_the_parts_of_a_finding,
        });
        let is_a_statement = self.is_a_statement(&self.varies.without_what_varies(line));
        if says_whether_it_lands {
            return is_above_findings || !is_a_statement || self.gives_the_verdict.is_match(line);
        }
        let ends_a_sentence = line.trim_end_matches(['*', '_', ' ']).ends_with('.');
        let is_above_text = below.is_some_and(|below| !is_marked(below));
        !is_a_statement
            && !ends_a_sentence
            && (is_above_findings
                || is_above_text && self.is_beside_a_topic(lines, mark)
                || self.is_the_title(lines, at))
    }

    fn is_beside_a_topic(&self, lines: &[&str], mark: Mark) -> bool {
        mark.is_heading()
            && lines.iter().any(|line| {
                self.mark(line) == Some(mark)
                    && self.says_nothing_of_a_finding(line)
                    && !self.says_whether_it_lands(line)
            })
    }

    fn is_the_title(&self, lines: &[&str], at: usize) -> bool {
        self.mark(lines[at]) == Some(Mark::Heading { level: 1 })
            && lines[at + 1..]
                .iter()
                .filter_map(|line| self.mark(line))
                .find(|mark| mark.is_heading())
                .is_some_and(|next| next.depth() > 1)
    }

    fn says_whether_it_lands(&self, line: &str) -> bool {
        self.varies.without_what_varies(line) == line
            && self.words(line).is_subset(&self.say_whether_it_lands)
    }

    fn says_nothing_of_a_finding(&self, line: &str) -> bool {
        let is_a_name = matches!(self.mark(line), Some(Mark::Heading { .. } | Mark::Bold));
        is_a_name
            && self.varies.without_what_varies(line) == line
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
