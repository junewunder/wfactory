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
const ASKS_FOR_IT: [&str; 13] = [
    "skip", "skipping", "forget", "omit", "miss", "hesitate", "ignore", "bypass", "need", "fail",
    "worry", "assume", "neglect",
];
const TAKES_IT_AWAY: [&str; 6] = ["remove", "delete", "drop", "disable", "unset", "removing"];
const BEGINS_ANOTHER_CLAUSE: [&str; 9] = [
    "is", "are", "does", "has", "will", "can", "must", "should", "would",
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
                if before.is_empty() {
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
                let is_passive = self.word(ends) == "be"
                    || ["is", "are"].contains(&self.word_before(ban.begins));
                if is_passive {
                    return self.before(begins);
                }
                let after = self.after(ends);
                if !after.is_empty() || self.asks_for_something(ends) {
                    return after;
                }
                let has_a_subject = begins.checked_sub(1).and_then(|at| self.span(at));
                if has_a_subject.is_some() && (is_modal || follows_a_modal) {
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

    fn next_in_the_list(&self, at: usize) -> Option<usize> {
        let next = (at + 1..self.tokens.len()).find(|later| self.span(*later).is_some())?;
        let joined = (at + 1..next).any(|between| JOINS.contains(&self.word(between)));
        let after = self.word(next + 1);
        if self.is_glue(at + 1..next) {
            let begins_a_clause = if joined {
                BEGINS_ANOTHER_CLAUSE.contains(&after)
            } else {
                let goes_on = [&LIST_GLUE[..], &GOES_ON, &TURNS_AWAY];
                !after.is_empty() && !goes_on.iter().any(|words| words.contains(&after))
            };
            return (!begins_a_clause).then_some(next);
        }
        let opens = at + 1 + usize::from(self.tokens[at + 1] == Token::Mark(','));
        let is_another_deed = ["or", "nor"].contains(&self.word(opens))
            && next - opens <= 4
            && (opens + 1..next).all(|between| {
                let word = self.word(between);
                !word.is_empty()
                    && !TURNS_AWAY.contains(&word)
                    && !ASKS_FOR_IT.contains(&word)
                    && !PEOPLE.contains(&word)
                    && !["it", "else"].contains(&word)
            });
        is_another_deed.then_some(next)
    }

    fn is_glue(&self, between: Range<usize>) -> bool {
        between.into_iter().all(|at| match &self.tokens[at] {
            Token::Word(word) => LIST_GLUE.contains(&word.as_str()),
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
        ] {
            assert_eq!(forbidden_in(text), [""; 0], "{text}");
        }
    }
}
