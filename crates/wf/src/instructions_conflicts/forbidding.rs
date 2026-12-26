use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Command,
    Variable,
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Mark(char),
    Span(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Says {
    NotTo,
    NotThis,
    IsForbidden,
}

struct Ban {
    says: Says,
    begins: usize,
    ends: usize,
}

const MARKS: [char; 8] = [',', ';', ':', '(', ')', '|', '\u{2014}', '\u{2013}'];
const LIST_GLUE: [&str; 9] = [
    "and", "or", "nor", "the", "a", "any", "also", "even", "either",
];
const JOINS: [&str; 3] = ["and", "or", "nor"];
const BEGINS_AN_EXAMPLE: [&str; 8] = ["such", "as", "e.g", "i.e", "like", "for", "example", "the"];
const TURNS_AWAY: [&str; 28] = [
    "without", "unless", "until", "before", "after", "when", "if", "while", "because", "since",
    "so", "except", "outside", "but", "besides", "than", "instead", "rather", "once", "where",
    "then", "only", "just", "that", "which", "what", "by", "whether",
];
const ASKS_FOR_IT: [&str; 15] = [
    "skip", "skipping", "forget", "omit", "miss", "hesitate", "ignore", "bypass", "need", "fail",
    "worry", "assume", "neglect", "leave", "leaving",
];
const LEFT_OUT: [&str; 12] = [
    "left",
    "unset",
    "empty",
    "blank",
    "missing",
    "absent",
    "skipped",
    "omitted",
    "forgotten",
    "ignored",
    "bypassed",
    "avoided",
];
const TAKES_IT_AWAY: [&str; 6] = ["remove", "delete", "drop", "disable", "unset", "removing"];
const BEGINS_ANOTHER_CLAUSE: [&str; 22] = [
    "is", "are", "was", "were", "do", "does", "has", "have", "had", "will", "can", "could", "may",
    "might", "must", "should", "would", "cannot", "can't", "won't", "doesn't", "isn't",
];
const HAPPENS: [&str; 10] = [
    "fails",
    "breaks",
    "crashes",
    "errors",
    "stops",
    "hangs",
    "complains",
    "works",
    "exists",
    "runs",
];
const SAYS_HOW: [&str; 5] = ["already", "always", "also", "still", "now"];
const SAYS_WHAT_IT_IS: [&str; 44] = [
    "environment",
    "env",
    "variable",
    "variables",
    "var",
    "vars",
    "file",
    "files",
    "lockfile",
    "lockfiles",
    "folder",
    "folders",
    "directory",
    "directories",
    "path",
    "paths",
    "command",
    "commands",
    "script",
    "scripts",
    "program",
    "programs",
    "tool",
    "tools",
    "target",
    "targets",
    "task",
    "tasks",
    "step",
    "steps",
    "setting",
    "settings",
    "option",
    "options",
    "flag",
    "flags",
    "key",
    "keys",
    "value",
    "values",
    "call",
    "calls",
    "package",
    "packages",
];
const CAREFUL: [&str; 6] = ["care", "careful", "sure", "certain", "cautious", "mindful"];
const ADVISES: [&str; 8] = [
    "try",
    "remember",
    "prefer",
    "aim",
    "important",
    "best",
    "better",
    "ought",
];
const GOES_ON: [&str; 9] = [
    "in", "on", "for", "from", "to", "at", "with", "into", "yourself",
];
const PEOPLE: [&str; 4] = ["you", "we", "they", "i"];
const IF: [&str; 6] = ["if", "when", "because", "since", "unless", "while"];
const POINTS_BACK: [&str; 13] = [
    "it", "them", "this", "these", "those", "directly", "manually", "here", "there", "anything",
    "anywhere", "yourself", "ever",
];

pub fn forbidden(text: &str, code_spans: &[Range<usize>], kinds: &[Option<Kind>]) -> Vec<usize> {
    let sentence = Sentence {
        tokens: tokens(text, code_spans),
        kinds,
    };
    let mut forbidden: Vec<usize> = (0..sentence.tokens.len())
        .filter_map(|at| sentence.ban_at(at))
        .flat_map(|ban| sentence.governed_by(&ban))
        .collect();
    forbidden.sort_unstable();
    forbidden.dedup();
    forbidden
}

fn tokens(text: &str, code_spans: &[Range<usize>]) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut from = 0;
    for (n, span) in code_spans.iter().enumerate() {
        add_words(&text[from..span.start], &mut tokens);
        tokens.push(Token::Span(n));
        from = span.end;
    }
    add_words(&text[from..], &mut tokens);
    tokens
}

fn add_words(text: &str, tokens: &mut Vec<Token>) {
    let text = text.replace('\u{2019}', "'").to_lowercase();
    for written in text.split_whitespace() {
        let joins = match written {
            "/" | "and/or" => Some("or"),
            "&" => Some("and"),
            _ => None,
        };
        if let Some(joins) = joins {
            tokens.push(Token::Word(joins.to_owned()));
            continue;
        }
        if written.chars().all(|letter| letter == '-') {
            tokens.push(Token::Mark('-'));
            continue;
        }
        for part in written.split_inclusive(MARKS) {
            let mark = part.chars().next_back().filter(|it| MARKS.contains(it));
            let word = part.trim_matches(|it: char| !it.is_alphanumeric());
            if !word.is_empty() {
                tokens.push(Token::Word(word.to_owned()));
            }
            tokens.extend(mark.map(Token::Mark));
        }
    }
}

struct Sentence<'a> {
    tokens: Vec<Token>,
    kinds: &'a [Option<Kind>],
}

impl Sentence<'_> {
    fn word(&self, at: usize) -> &str {
        match self.tokens.get(at) {
            Some(Token::Word(word)) => word,
            _ => "",
        }
    }

    fn word_before(&self, at: usize) -> &str {
        at.checked_sub(1).map_or("", |before| self.word(before))
    }

    fn span(&self, at: usize) -> Option<usize> {
        match self.tokens.get(at) {
            Some(Token::Span(span)) => Some(*span),
            _ => None,
        }
    }

    fn is_a_mark(&self, at: usize) -> bool {
        matches!(self.tokens.get(at), Some(Token::Mark(_)))
    }

    fn ban_at(&self, at: usize) -> Option<Ban> {
        let (before, next) = (self.word_before(at), self.word(at + 1));
        let ban = |says, ends| {
            Some(Ban {
                says,
                begins: at,
                ends,
            })
        };
        match (self.word(at), next) {
            ("never", next) if describes(next) => None,
            ("never" | "don't", _) if self.is_only_supposed(at) => None,
            ("do", "not") if self.is_only_supposed(at) => None,
            ("never" | "don't" | "mustn't" | "shouldn't", _) => ban(Says::NotTo, at + 1),
            ("do" | "must" | "should" | "shall", "not") => ban(Says::NotTo, at + 2),
            ("can" | "may", "not") if PEOPLE.contains(&before) => ban(Says::NotTo, at + 2),
            ("cannot" | "can't", _) if PEOPLE.contains(&before) => ban(Says::NotTo, at + 1),
            ("avoid", _) if before != "to" => ban(Says::NotTo, at + 1),
            ("not", "to") if self.tells_not_to(at) => ban(Says::NotTo, at + 2),
            ("avoided", _) if self.is_to_be(at) => ban(Says::IsForbidden, at + 1),
            ("refrain", "from") | ("stop", "using") => ban(Says::NotTo, at + 2),
            ("instead", "of") | ("rather", "than") if !self.is_in_a_ban(at) => {
                ban(Says::NotThis, at + 2)
            }
            ("not", "allowed" | "permitted") => ban(Says::IsForbidden, at + 2),
            ("forbidden" | "prohibited" | "banned" | "disallowed" | "off-limits", _)
                if before != "not" =>
            {
                ban(Says::IsForbidden, at + 1)
            }
            ("not" | "no", _) => {
                let opens = at == 0 || self.is_a_mark(at - 1) || ["and", "but"].contains(&before);
                let names = at + 1 + usize::from(["the", "with", "via"].contains(&next));
                (opens && self.span(names).is_some())
                    .then(|| ban(Says::NotThis, at + 1))
                    .flatten()
            }
            _ => None,
        }
    }

    fn tells_not_to(&self, at: usize) -> bool {
        let is_supposed = (at.saturating_sub(4)..at)
            .any(|it| IF.contains(&self.word(it)) && PEOPLE.contains(&self.word(it + 1)));
        let Some(before) = at.checked_sub(1).filter(|_| !is_supposed) else {
            return false;
        };
        let (word, earlier) = (self.word(before), self.word_before(before));
        if CAREFUL.contains(&word) {
            return !["takes", "is", "was"].contains(&earlier);
        }
        if ["is", "are"].contains(&word) {
            let is_said_of_a_name = before.checked_sub(1).and_then(|it| self.span(it)).is_some();
            return self.word(at + 2) == "be"
                || is_said_of_a_name
                || PEOPLE.contains(&earlier)
                || earlier == "agents";
        }
        ADVISES.contains(&word)
    }

    fn is_to_be(&self, at: usize) -> bool {
        let before = || (at.saturating_sub(4)..at).map(|it| self.word(it));
        before().any(|word| ["must", "should", "shall", "to", "best", "better"].contains(&word))
            && !before().any(|word| ["not", "never", "if"].contains(&word))
    }

    fn is_only_supposed(&self, at: usize) -> bool {
        let before = at - usize::from(PEOPLE.contains(&self.word_before(at)));
        IF.contains(&self.word_before(before))
    }

    fn is_in_a_ban(&self, at: usize) -> bool {
        let begins = (0..at)
            .rev()
            .find(|before| self.is_a_mark(*before))
            .map_or(0, |mark| mark + 1);
        (begins..at).any(|earlier| self.ban_at(earlier).is_some())
    }

    fn governed_by(&self, ban: &Ban) -> Vec<usize> {
        match ban.says {
            Says::NotThis => self.after(ban.ends),
            Says::IsForbidden => {
                let before = self.before(ban.begins);
                let another_clause_follows = self.tokens.get(ban.ends) == Some(&Token::Mark(','))
                    || JOINS.contains(&self.word(ban.ends));
                if before.is_empty() && !another_clause_follows {
                    self.after(ban.ends)
                } else {
                    before
                }
            }
            Says::NotTo => {
                let modal = ["must", "should", "shall"];
                let is_modal = modal.contains(&self.word(ban.begins))
                    || ["mustn't", "shouldn't"].contains(&self.word(ban.begins));
                let follows_a_modal = modal.contains(&self.word_before(ban.begins));
                let begins = ban.begins - usize::from(follows_a_modal);
                let ends = ban.ends + usize::from(self.word(ban.ends) == "ever");
                let is_not_to = self.word(ban.begins) == "not";
                let follows_is = ["is", "are"].contains(&self.word_before(ban.begins));
                let is_passive = self.word(ends) == "be" || (follows_is && !is_not_to);
                if is_passive {
                    let done = self.word(ends + usize::from(self.word(ends) == "be"));
                    return if LEFT_OUT.contains(&done) {
                        Vec::new()
                    } else {
                        self.before(begins)
                    };
                }
                let after = self.after(ends);
                if !after.is_empty() || self.asks_for_something(ends) {
                    return after;
                }
                let subject_ends = begins - usize::from(is_not_to && follows_is);
                let has_a_subject = subject_ends.checked_sub(1).and_then(|at| self.span(at));
                let says_so = is_modal || follows_a_modal || (is_not_to && follows_is);
                if has_a_subject.is_some() && says_so {
                    return self.before(begins);
                }
                self.what_it_points_back_to(ban.begins, ends)
            }
        }
    }

    fn asks_for_something(&self, from: usize) -> bool {
        (from..self.tokens.len())
            .take_while(|at| !self.is_a_mark(*at) && self.span(*at).is_none())
            .any(|at| ASKS_FOR_IT.contains(&self.word(at)))
    }

    fn after(&self, from: usize) -> Vec<usize> {
        let Some(first) = (from..self.tokens.len()).find(|at| self.span(*at).is_some()) else {
            return Vec::new();
        };
        if !self.leads_to(from, first) {
            return Vec::new();
        }
        let takes_away = (from..first).any(|at| TAKES_IT_AWAY.contains(&self.word(at)));
        let mut governed = vec![first];
        let mut at = first;
        while let Some(next) = self.next_in_the_list(at) {
            governed.push(next);
            at = next;
        }
        governed
            .into_iter()
            .filter_map(|at| self.span(at))
            .filter(|span| !takes_away || self.kinds[*span] == Some(Kind::Path))
            .collect()
    }

    fn leads_to(&self, from: usize, first: usize) -> bool {
        let is_an_aside = self.tokens.get(from) == Some(&Token::Mark(','));
        (from..first).all(|at| match &self.tokens[at] {
            Token::Word(word) if JOINS.contains(&word.as_str()) => {
                self.still_forbids(at, first, self.has_its_object(from, at))
            }
            Token::Word(word) => {
                let is_no_duty = word == "have" && self.word(at + 1) == "to";
                !TURNS_AWAY.contains(&word.as_str())
                    && !ASKS_FOR_IT.contains(&word.as_str())
                    && !is_no_duty
            }
            Token::Mark(',') => {
                is_an_aside || (at..first).any(|later| JOINS.contains(&self.word(later)))
            }
            Token::Mark(';' | '|') => false,
            Token::Mark(_) => (at + 1..first).all(|later| {
                BEGINS_AN_EXAMPLE.contains(&self.word(later))
                    || self.tokens[later] == Token::Mark(',')
            }),
            Token::Span(_) => true,
        })
    }

    fn has_its_object(&self, from: usize, join: usize) -> bool {
        let is_a_comma = |at: &usize| self.tokens[*at] == Token::Mark(',');
        let words = |between: &[usize]| {
            let said = between.iter().map(|at| self.word(*at));
            said.filter(|word| !word.is_empty() && *word != "ever" && !says_how(word))
                .count()
        };
        let before: Vec<usize> = (from..join).collect();
        let parts: Vec<usize> = before
            .split(|at| is_a_comma(at) || JOINS.contains(&self.word(*at)))
            .map(words)
            .filter(|words| *words > 0)
            .collect();
        let is_set_off = join > from && is_a_comma(&(join - 1));
        parts.iter().any(|words| *words > 1) || (is_set_off && parts.len() == 1)
    }

    fn still_forbids(&self, join: usize, span: usize, has_an_object: bool) -> bool {
        let is_set_off = join > 0 && self.tokens[join - 1] == Token::Mark(',');
        if self.begins_a_clause(span, is_set_off) {
            return false;
        }
        if self.is_glue(join + 1..span) {
            return true;
        }
        let deed = self.word(join + 1);
        let shares_the_ban =
            !has_an_object || ["or", "nor"].contains(&self.word(join)) || deed.ends_with("ing");
        let is_told_of = LIST_GLUE.contains(&deed) || deed == "ci";
        shares_the_ban
            && (join + 1..span).all(|between| {
                let word = self.word(between);
                !TURNS_AWAY.contains(&word)
                    && !ASKS_FOR_IT.contains(&word)
                    && !PEOPLE.contains(&word)
                    && !["it", "else"].contains(&word)
                    && !(is_told_of && describes(word) && !SAYS_WHAT_IT_IS.contains(&word))
            })
    }

    fn past_what_it_is(&self, span: usize) -> usize {
        (span + 1..self.tokens.len())
            .find(|at| !SAYS_WHAT_IT_IS.contains(&self.word(*at)))
            .unwrap_or(self.tokens.len())
    }

    fn begins_a_clause(&self, span: usize, is_set_off: bool) -> bool {
        let mut verb = self.past_what_it_is(span);
        while says_how(self.word(verb)) {
            verb += 1;
        }
        let (word, object) = (self.word(verb), self.word(verb + 1));
        if BEGINS_ANOTHER_CLAUSE.contains(&word) || HAPPENS.contains(&word) {
            return true;
        }
        if word.is_empty() || goes_on(word) || ["as", "this", "across"].contains(&word) {
            return false;
        }
        let has_an_object =
            self.span(verb + 1).is_some() || !(object.is_empty() || goes_on(object));
        ["it", "them"].contains(&object) || (describes(word) && (is_set_off || has_an_object))
    }

    fn next_in_the_list(&self, at: usize) -> Option<usize> {
        let next = (at + 1..self.tokens.len()).find(|later| self.span(*later).is_some())?;
        let join = (at + 1..next).find(|between| JOINS.contains(&self.word(*between)));
        if self.is_glue(at + 1..next) {
            let goes_on = if let Some(join) = join {
                self.still_forbids(join, next, true)
            } else {
                let is_an_aside = (at + 1..next).any(|it| self.tokens[it] == Token::Mark('('));
                let mut after = self.past_what_it_is(next);
                while says_how(self.word(after)) {
                    after += 1;
                }
                let after = self.word(after);
                !is_an_aside && (after.is_empty() || goes_on(after))
            };
            return goes_on.then_some(next);
        }
        let ends = self.past_what_it_is(at);
        let opens = ends + usize::from(self.tokens[ends] == Token::Mark(','));
        let is_another_deed = join == Some(opens)
            && next - opens <= 4
            && (opens + 1..next).all(|between| !self.word(between).is_empty())
            && self.still_forbids(opens, next, true);
        is_another_deed.then_some(next)
    }

    fn is_glue(&self, between: Range<usize>) -> bool {
        between.into_iter().all(|at| match &self.tokens[at] {
            Token::Word(word) => {
                LIST_GLUE.contains(&word.as_str()) || SAYS_WHAT_IT_IS.contains(&word.as_str())
            }
            Token::Mark(mark) => [',', '(', ')'].contains(mark),
            Token::Span(_) => false,
        })
    }

    fn before(&self, until: usize) -> Vec<usize> {
        let mut governed = Vec::new();
        let mut nearest = until;
        let mut joined = false;
        for at in (0..until).rev() {
            let Some(span) = self.span(at) else {
                continue;
            };
            let between = at + 1..nearest;
            let has_a_mark = between.clone().any(|it| self.is_a_mark(it));
            joined |= between.clone().any(|it| JOINS.contains(&self.word(it)));
            let is_a_list = !governed.is_empty() && joined && self.is_glue(between);
            if has_a_mark && !is_a_list {
                break;
            }
            governed.push(span);
            nearest = at;
        }
        governed
    }

    fn what_it_points_back_to(&self, ban: usize, deed: usize) -> Vec<usize> {
        let mut verb = deed;
        while JOINS.contains(&self.word(verb + 1)) {
            verb += 2;
        }
        let after = self.word(verb + 1);
        let has_no_object = [&POINTS_BACK[..], &TURNS_AWAY, &GOES_ON]
            .iter()
            .any(|words| words.contains(&after))
            || after.is_empty();
        let done_to = match self.word(deed) {
            "edit" | "modify" | "touch" | "change" | "commit" | "delete" | "remove" | "move"
            | "rename" | "write" => Some(Kind::Path),
            "run" | "execute" | "call" | "invoke" => Some(Kind::Command),
            "set" | "export" | "define" | "override" => Some(Kind::Variable),
            "use" => None,
            _ => return Vec::new(),
        };
        let fits = |at: &usize| {
            self.span(*at)
                .and_then(|span| self.kinds[span])
                .is_some_and(|kind| done_to.is_none_or(|wanted| wanted == kind))
        };
        let Some(first) = (0..ban).find(fits).filter(|_| has_no_object) else {
            return Vec::new();
        };
        let mut governed = vec![first];
        let mut at = first;
        while let Some(next) = self
            .next_in_the_list(at)
            .filter(|next| *next < ban && fits(next))
        {
            governed.push(next);
            at = next;
        }
        governed.iter().filter_map(|at| self.span(*at)).collect()
    }
}

fn says_how(word: &str) -> bool {
    word.ends_with("ly") || SAYS_HOW.contains(&word)
}

fn goes_on(word: &str) -> bool {
    [&LIST_GLUE[..], &GOES_ON, &TURNS_AWAY]
        .iter()
        .any(|words| words.contains(&word))
}

fn describes(verb: &str) -> bool {
    verb.ends_with('s') && !verb.ends_with("ss")
}

#[cfg(test)]
mod tests {
    use super::{Kind, forbidden};

    fn forbidden_in(text: &str) -> Vec<&str> {
        let ticks: Vec<usize> = text.match_indices('`').map(|(at, _)| at).collect();
        let spans: Vec<_> = ticks.chunks(2).map(|pair| pair[0] + 1..pair[1]).collect();
        let kinds: Vec<Option<Kind>> = spans
            .iter()
            .map(|span| match &text[span.clone()] {
                name if name.contains('/') => Some(Kind::Path),
                name if name.contains('_') => Some(Kind::Variable),
                _ => Some(Kind::Command),
            })
            .collect();
        forbidden(text, &spans, &kinds)
            .into_iter()
            .map(|span| &text[spans[span].clone()])
            .collect()
    }

    #[test]
    fn a_ban_covers_what_it_is_said_of_and_not_the_rest_of_the_sentence() {
        for (text, names) in [
            ("Never edit `gen/`; run `make gen`", &["gen/"][..]),
            ("Never edit `gen/`, run `make gen`.", &["gen/"]),
            ("Never edit `gen/`, `make gen` writes it.", &["gen/"]),
            ("Never edit `gen/` (run `make gen`).", &["gen/"]),
            ("Never edit `gen/`: run `make gen`.", &["gen/"]),
            ("Never edit `gen/` \u{2014} run `make gen`.", &["gen/"]),
            ("Never edit `gen/` and run `make gen` instead.", &["gen/"]),
            ("Run `make gen`, never edit `gen/`.", &["gen/"]),
            ("Run `make gen` instead of editing `gen/`.", &["gen/"]),
            ("Use `pnpm`, not `npm`.", &["npm"]),
            ("Use `pnpm` rather than `npm`.", &["npm"]),
            ("Don\u{2019}t use `npm` instead of `pnpm`.", &["npm"]),
            (
                "Do not set `A_B`, `C_D` or `E_F` in dev.",
                &["A_B", "C_D", "E_F"],
            ),
            ("Never set `A_B`, `C_D`.", &["A_B", "C_D"]),
            (
                "Never set the addresses (`A_B` and `C_D`).",
                &["A_B", "C_D"],
            ),
            ("Never edit `gen/` or commit `dist/`.", &["gen/", "dist/"]),
            ("Do not edit, stage or commit `gen/`.", &["gen/"]),
            ("Never, ever, run `npm`.", &["npm"]),
            ("Never set `A_B` outside CI.", &["A_B"]),
            ("In CI you must not set `A_B`.", &["A_B"]),
            ("After `make gen`, `gen/` must never be edited.", &["gen/"]),
            (
                "`A_B`, `C_D` and `E_F` should not be set.",
                &["A_B", "C_D", "E_F"],
            ),
            ("`A_B` must not appear in dev.", &["A_B"]),
            ("`npm` is not allowed here, use `pnpm`.", &["npm"]),
            ("Forbidden: `npm`.", &["npm"]),
            ("Avoid `npm`.", &["npm"]),
            ("`gen/`: written by `make gen`, do not edit", &["gen/"]),
            (
                "Run `make gen` to write `gen/`, and never edit it by hand.",
                &["gen/"],
            ),
            ("Never delete `gen/`.", &["gen/"]),
            ("Never edit `gen/`, and `make gen` writes it.", &["gen/"]),
            (
                "Never edit `gen/`, or `make gen` overwrites your change.",
                &["gen/"],
            ),
            ("Never edit `gen/`, or `make gen` fails.", &["gen/"]),
            ("Never edit `gen/` and `make gen` writes it.", &["gen/"]),
            (
                "Never edit `gen/`, and the `make gen` command already writes it.",
                &["gen/"],
            ),
            ("Never edit `gen/`, or CI runs `make gen`.", &["gen/"]),
            ("Never edit `gen/` (`make gen`).", &["gen/"]),
            (
                "Never set the `A_B` variable or the `C_D` variable.",
                &["A_B", "C_D"],
            ),
            (
                "Never edit `gen/` files or `dist/` files.",
                &["gen/", "dist/"],
            ),
            (
                "Never edit `gen/` files or commit `dist/` files.",
                &["gen/", "dist/"],
            ),
            ("Never set `A_B`/`C_D` locally.", &["A_B", "C_D"]),
            ("Never set `A_B` and/or `C_D`.", &["A_B", "C_D"]),
            ("`A_B`/`C_D` must not be set.", &["A_B", "C_D"]),
            ("Never use `npm` or `yarn` workspaces.", &["npm", "yarn"]),
            ("Never edit lockfiles, snapshots or `gen/`.", &["gen/"]),
            ("Never edit lockfiles or commit `gen/`.", &["gen/"]),
            ("Never edit and commit `gen/`.", &["gen/"]),
            ("Do not edit, stage, and commit `gen/`.", &["gen/"]),
            ("Avoid pushing to main and running `npm`.", &["npm"]),
            ("Take care not to set `A_B`.", &["A_B"]),
            ("When you deploy, be careful not to set `A_B`.", &["A_B"]),
            ("You are not to set `A_B`.", &["A_B"]),
            ("`A_B` is not to be set.", &["A_B"]),
            ("`A_B` is not to appear in dev.", &["A_B"]),
            ("`A_B` must be avoided.", &["A_B"]),
            ("`npm` should be avoided, use `pnpm`.", &["npm"]),
            ("`npm` is best avoided.", &["npm"]),
        ] {
            let mut found = forbidden_in(text);
            found.sort_by_key(|name| text.find(&format!("`{name}`")));
            assert_eq!(found, names, "{text}");
        }
    }

    #[test]
    fn a_ban_on_something_else_or_on_leaving_a_name_out_forbids_no_name() {
        for text in [
            "Never push without `make test`.",
            "Never commit before `make test` passes.",
            "Never use anything but `pnpm`.",
            "Do not use a tool other than `pnpm`.",
            "Never skip `make test`.",
            "Don't forget to run `make test`.",
            "You do not need to run `make test`.",
            "You don't have to run `make test`.",
            "Never unset `A_B`.",
            "Do not just run `make test`.",
            "Never edit what `make gen` writes.",
            "Do not guess, run `make test`.",
            "If you do not set `A_B`, the server fails.",
            "`make dev` never sets `A_B`.",
            "Set `A_B` to avoid a slow start.",
            "Run `make test`, and never push to main.",
            "`npm` is not forbidden.",
            "Export `A_B`.",
            "Never edit generated files, and run `make gen`.",
            "Never push to main and run `make test` first.",
            "Don't edit generated files, or `make check` fails.",
            "Never edit generated files, and `make gen` writes them.",
            "Never edit generated files, or the build fails in `make check`.",
            "Never guess, and run `make test`.",
            "Pushing to main is not allowed, run `make test`.",
            "Pushing to main should be avoided, and `make test` run first.",
            "Never leave `A_B` unset.",
            "Do not leave `A_B` empty.",
            "`A_B` must not be left empty.",
            "`A_B` must never be unset.",
            "If you choose not to set `A_B`, the server fails.",
            "`make dev` takes care not to set `A_B`.",
            "The point is not to run `make test`.",
            "A slow start can be avoided with `A_B`.",
            "`make test` should not be avoided.",
        ] {
            assert_eq!(forbidden_in(text), [""; 0], "{text}");
        }
    }
}
