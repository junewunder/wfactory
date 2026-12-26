use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameKind {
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

enum Subject {
    Before,
    After,
    Both,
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
const NEGATES: [&str; 5] = ["not", "isn't", "aren't", "wasn't", "weren't"];
const BEGINS_AN_EXAMPLE: [&str; 8] = ["such", "as", "e.g", "i.e", "like", "for", "example", "the"];
const TURNS_AWAY: [&str; 28] = [
    "without", "unless", "until", "before", "after", "when", "if", "while", "because", "since",
    "so", "except", "outside", "but", "besides", "than", "instead", "rather", "once", "where",
    "then", "only", "just", "that", "which", "what", "by", "whether",
];
const SEPARATES_CLAUSES: [&str; 7] = ["because", "since", "so", "but", "where", "then", "whether"];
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
const NAMES_A_FILE: [&str; 10] = [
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
];
const NAMES_A_VARIABLE: [&str; 6] = [
    "variable",
    "variables",
    "var",
    "vars",
    "setting",
    "settings",
];
const NAMES_ANYTHING: [&str; 7] = [
    "anything",
    "everything",
    "something",
    "code",
    "output",
    "outputs",
    "artifacts",
];
const NAMES_OR_DOES: [&str; 3] = ["calls", "targets", "packages"];
const MADE: [&str; 7] = [
    "written",
    "generated",
    "created",
    "produced",
    "built",
    "made",
    "set",
];
const SAYS_WHERE_OR_WHEN: [&str; 6] = ["here", "there", "anywhere", "ever", "again", "anymore"];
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
const BEGINS_A_REQUEST: [&str; 6] = ["please", "always", "must", "should", "shall", "then"];
const IS_NOT_ASKED_OF_ALL: [&str; 17] = [
    "no", "nobody", "none", "neither", "nor", "not", "never", "nothing", "if", "when", "whether",
    "why", "what", "how", "which", "that", "don't",
];
const LEAVES_IT_OPEN: [&str; 4] = ["only", "unless", "rarely", "sparingly"];
const SAYS_WHEN: [&str; 5] = ["before", "after", "once", "until", "while"];
const SETS_A_CONDITION: [&str; 6] = [
    "if",
    "when",
    "whenever",
    "assuming",
    "optional",
    "optionally",
];
const SETS_A_CONDITION_IN_TWO: [(&str, &str); 13] = [
    ("in", "case"),
    ("provided", "that"),
    ("on", "request"),
    ("on", "demand"),
    ("as", "needed"),
    ("as", "necessary"),
    ("as", "required"),
    ("where", "needed"),
    ("where", "necessary"),
    ("should", "you"),
    ("should", "it"),
    ("should", "the"),
    ("should", "a"),
];
const FINDS_OUT: [&str; 7] = ["see", "check", "verify", "tell", "know", "confirm", "out"];
const TELLS_WHICH: [&str; 3] = ["that", "which", "who"];
const STANDS_BEFORE_A_VERB: [&str; 9] = [
    "is", "are", "was", "were", "must", "should", "shall", "can", "may",
];
const POINTS_WITH_THAT: [&str; 8] = [
    "after", "before", "do", "like", "with", "besides", "beyond", "than",
];
const POINTS_BACK: [&str; 13] = [
    "it", "them", "this", "these", "those", "directly", "manually", "here", "there", "anything",
    "anywhere", "yourself", "ever",
];

pub fn forbidden(
    text: &str,
    code_spans: &[Range<usize>],
    kinds: &[Option<NameKind>],
) -> Vec<usize> {
    let sentence = Sentence {
        tokens: tokens(text, code_spans),
        kinds,
    };
    let mut forbidden: Vec<usize> = (0..sentence.tokens.len())
        .filter_map(|at| sentence.ban_at(at))
        .filter_map(|ban| sentence.governed_by(&ban))
        .flatten()
        .collect();
    forbidden.sort_unstable();
    forbidden.dedup();
    forbidden
}

pub fn asked_for(
    text: &str,
    code_spans: &[Range<usize>],
    kinds: &[Option<NameKind>],
) -> Vec<usize> {
    let sentence = Sentence {
        tokens: tokens(text, code_spans),
        kinds,
    };
    let leaves_it_open = text.trim_end().ends_with('?')
        || (0..sentence.tokens.len()).any(|at| LEAVES_IT_OPEN.contains(&sentence.word(at)));
    if leaves_it_open {
        return Vec::new();
    }
    let forbidden = forbidden(text, code_spans, kinds);
    let mut asked: Vec<usize> = (0..sentence.tokens.len())
        .filter(|at| sentence.asks_at(*at) && !sentence.is_conditional(*at))
        .flat_map(|at| sentence.asked_from(at + 1))
        .filter(|span| !forbidden.contains(span))
        .collect();
    asked.sort_unstable();
    asked.dedup();
    asked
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
    kinds: &'a [Option<NameKind>],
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
            (word, "allowed" | "permitted") if NEGATES.contains(&word) => {
                ban(Says::IsForbidden, at + 2)
            }
            ("forbidden" | "prohibited" | "banned" | "disallowed" | "off-limits", _)
                if !NEGATES.contains(&before) =>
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

    fn clause_begins(&self, at: usize) -> usize {
        (0..at)
            .rev()
            .find(|before| self.is_a_mark(*before))
            .map_or(0, |mark| mark + 1)
    }

    fn asks_at(&self, at: usize) -> bool {
        let is_a_deed = match self.word(at) {
            "run" | "rerun" | "execute" => true,
            "use" => !["of", "case", "cases"].contains(&self.word(at + 1)),
            _ => false,
        };
        let begins = self.clause_begins(at);
        let is_asked_of_all = (begins..at).all(|it| !IS_NOT_ASKED_OF_ALL.contains(&self.word(it)));
        let is_asked = at == begins
            || BEGINS_A_REQUEST.contains(&self.word_before(at))
            || (self.word_before(at) == "and" && !(0..at).any(|it| self.ban_at(it).is_some()));
        is_a_deed && is_asked_of_all && is_asked
    }

    fn is_conditional(&self, request: usize) -> bool {
        let ends = (request..self.tokens.len())
            .find(|at| self.tokens[*at] == Token::Mark(';'))
            .unwrap_or(self.tokens.len());
        (0..ends).any(|at| self.sets_a_condition(at))
    }

    fn sets_a_condition(&self, at: usize) -> bool {
        let (word, before) = (self.word(at), self.word_before(at));
        let finds_out = FINDS_OUT.contains(&before)
            && (at.saturating_sub(3)..at - 1).any(|it| self.word(it) == "to");
        let holds_anyway = before == "even" || finds_out;
        (SETS_A_CONDITION.contains(&word) && !holds_anyway)
            || SETS_A_CONDITION_IN_TWO.contains(&(word, self.word(at + 1)))
    }

    fn asked_from(&self, from: usize) -> Vec<usize> {
        let Some(first) = (from..self.tokens.len()).find(|at| self.span(*at).is_some()) else {
            return Vec::new();
        };
        let turns_away = (from..first).any(|at| IS_NOT_ASKED_OF_ALL.contains(&self.word(at)));
        let is_taken_back = (first..self.tokens.len())
            .filter_map(|at| self.ban_at(at))
            .any(|ban| self.governed_by(&ban).is_none());
        if turns_away || is_taken_back {
            return Vec::new();
        }
        let governed = self.after(from);
        if governed.is_empty() && self.is_introduced(from, first) {
            return self.span(first).into_iter().collect();
        }
        governed
    }

    fn is_introduced(&self, from: usize, first: usize) -> bool {
        first > from
            && self.tokens[first - 1] == Token::Mark(':')
            && (from..first - 1).all(|at| {
                let word = self.word(at);
                !self.is_a_mark(at)
                    && !ASKS_FOR_IT.contains(&word)
                    && (SAYS_WHEN.contains(&word) || !TURNS_AWAY.contains(&word))
            })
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
        (self.clause_begins(at)..at)
            .any(|earlier| self.ban_at(earlier).is_some() && self.tells_which(earlier).is_none())
    }

    fn verb_begins(&self, ban: usize) -> usize {
        let mut verb = ban;
        while STANDS_BEFORE_A_VERB.contains(&self.word_before(verb))
            || says_how(self.word_before(verb))
        {
            verb -= 1;
        }
        verb
    }

    fn tells_which(&self, ban: usize) -> Option<usize> {
        let verb = self.verb_begins(ban);
        let before = self.word_before(verb);
        if TELLS_WHICH.contains(&before) {
            let pronoun = verb - 1;
            let points = before == "that" && POINTS_WITH_THAT.contains(&self.word_before(pronoun));
            return (!points).then_some(pronoun);
        }
        let deed = self.ban_at(ban).map_or("", |ban| self.word(ban.ends));
        let is_introduced = (ban..self.tokens.len())
            .find(|at| self.span(*at).is_some())
            .is_some_and(|span| span > 0 && self.tokens[span - 1] == Token::Mark(':'));
        let is_of_the_command = ["run", "rerun", "execute", "use"].contains(&deed);
        if !JOINS.contains(&before) || !is_introduced || is_of_the_command {
            return None;
        }
        (self.clause_begins(ban)..verb - 1)
            .filter(|earlier| self.ban_at(*earlier).is_some())
            .find_map(|earlier| self.tells_which(earlier))
    }

    fn is_said_of_a_name(&self, pronoun: usize) -> bool {
        (0..pronoun)
            .rev()
            .find(|at| !SAYS_WHAT_IT_IS.contains(&self.word(*at)))
            .is_some_and(|at| self.span(at).is_some())
    }

    fn governed_by(&self, ban: &Ban) -> Option<Vec<usize>> {
        let tells_which = self.tells_which(ban.begins);
        let names = match ban.says {
            Says::IsForbidden if tells_which.is_some() && self.word(ban.ends) == "to" => {
                return None;
            }
            Says::NotThis => self.after(ban.ends),
            Says::IsForbidden => {
                let another_clause_follows = self.tokens.get(ban.ends) == Some(&Token::Mark(','))
                    || JOINS.contains(&self.word(ban.ends));
                let before = self.before(ban.begins);
                if before.is_some() || another_clause_follows {
                    return before;
                }
                self.after(ban.ends)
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
                let is_of_something_else =
                    |pronoun| !is_passive || !self.is_said_of_a_name(pronoun);
                if tells_which.is_some_and(is_of_something_else) {
                    return None;
                }
                if is_passive {
                    let done = self.word(ends + usize::from(self.word(ends) == "be"));
                    return if LEFT_OUT.contains(&done) {
                        None
                    } else {
                        self.before(begins)
                    };
                }
                let after = self.after(ends);
                let subject_ends = begins - usize::from(is_not_to && follows_is);
                let has_a_subject = subject_ends.checked_sub(1).and_then(|at| self.span(at));
                let says_so = is_modal || follows_a_modal || (is_not_to && follows_is);
                if !after.is_empty() || self.asks_for_something(ends) {
                    after
                } else if has_a_subject.is_some() && says_so {
                    return self.before(begins);
                } else {
                    self.what_it_points_back_to(ban.begins, ends)
                }
            }
        };
        (!names.is_empty()).then_some(names)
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
            .filter(|span| !takes_away || self.kinds[*span] == Some(NameKind::Path))
            .collect()
    }

    fn leads_to(&self, from: usize, first: usize) -> bool {
        if self.tells_which_things(first) {
            return false;
        }
        let is_an_aside = self.tokens.get(from) == Some(&Token::Mark(','));
        (from..first).all(|at| match &self.tokens[at] {
            Token::Word(word) if JOINS.contains(&word.as_str()) => {
                let is_a_list = self.parts(from, at).len() > 1;
                let is_set_off = self.is_set_off(at) && !is_a_list;
                self.still_forbids(at, first, is_set_off, self.has_its_object(from, at))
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

    fn is_a_comma(&self, at: usize) -> bool {
        self.tokens.get(at) == Some(&Token::Mark(','))
    }

    fn is_set_off(&self, join: usize) -> bool {
        join.checked_sub(1).is_some_and(|at| self.is_a_comma(at))
    }

    fn parts(&self, from: usize, join: usize) -> Vec<usize> {
        let words = |between: &[usize]| {
            let said = between.iter().map(|at| self.word(*at));
            said.filter(|word| !word.is_empty() && *word != "ever" && !says_how(word))
                .count()
        };
        let before: Vec<usize> = (from..join).collect();
        before
            .split(|at| self.is_a_comma(*at) || JOINS.contains(&self.word(*at)))
            .map(words)
            .filter(|words| *words > 0)
            .collect()
    }

    fn has_its_object(&self, from: usize, join: usize) -> bool {
        let parts = self.parts(from, join);
        let is_set_off = join > from && self.is_set_off(join);
        parts.iter().any(|words| *words > 1) || (is_set_off && parts.len() == 1)
    }

    fn follows_a_comma_in_a_list(&self, at: usize) -> bool {
        let Some(earlier) = (0..at).rev().find(|it| self.span(*it).is_some()) else {
            return false;
        };
        let mut between = earlier + 1..at;
        self.is_glue(between.clone())
            && between.clone().any(|it| self.is_a_comma(it))
            && !between.any(|it| JOINS.contains(&self.word(it)))
    }

    fn tells_which_things(&self, span: usize) -> bool {
        let thing = self.word_before(self.name_begins(span));
        let is_a_thing = SAYS_WHAT_IT_IS.contains(&thing)
            || NAMES_ANYTHING.contains(&thing)
            || (describes(thing) && !is_no_verb(thing));
        let next = self.word(span + 1);
        let verb = if NAMES_OR_DOES.contains(&next) {
            next
        } else {
            self.verb_after(span).1
        };
        (is_a_thing && describes(verb) && !is_no_verb(verb)) || self.tells_who_makes_them(span)
    }

    fn tells_who_makes_them(&self, span: usize) -> bool {
        let is_a_command = |at: usize| {
            self.span(at)
                .is_some_and(|it| self.kinds[it] == Some(NameKind::Command))
        };
        if !is_a_command(span) {
            return false;
        }
        let command = self.name_begins(span);
        let before = self.word_before(command);
        if before == "by" {
            return MADE.contains(&self.word_before(command - 1));
        }
        let relative = matches!(before, "that" | "which");
        let thing = if relative {
            self.word_before(command - 1)
        } else {
            before
        };
        let is_no_command = NAMES_A_FILE.contains(&thing)
            || NAMES_A_VARIABLE.contains(&thing)
            || NAMES_ANYTHING.contains(&thing)
            || (relative && self.is_said_of_a_name(command - 1));
        if !is_no_command {
            return false;
        }
        let mut last = span;
        while let Some(next) = (last + 1..self.tokens.len())
            .find(|at| self.span(*at).is_some())
            .filter(|next| is_a_command(*next) && self.is_glue(last + 1..*next))
        {
            last = next;
        }
        let (at, verb) = self.verb_after(last);
        let has_made_them = ["has", "have"].contains(&verb);
        !(verb.is_empty()
            || goes_on(verb)
            || (is_no_verb(verb) && !has_made_them)
            || SAYS_WHERE_OR_WHEN.contains(&verb)
            || verb == "shall"
            || self.ban_at(at).is_some())
    }

    fn name_begins(&self, span: usize) -> usize {
        span - usize::from(["the", "a"].contains(&self.word_before(span)))
    }

    fn verb_after(&self, span: usize) -> (usize, &str) {
        let mut verb = self.past_what_it_is(span);
        while says_how(self.word(verb)) {
            verb += 1;
        }
        (verb, self.word(verb))
    }

    fn still_forbids(
        &self,
        join: usize,
        span: usize,
        is_set_off: bool,
        has_an_object: bool,
    ) -> bool {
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
        let (verb, word) = self.verb_after(span);
        let object = self.word(verb + 1);
        if BEGINS_ANOTHER_CLAUSE.contains(&word) || HAPPENS.contains(&word) {
            return true;
        }
        if word.is_empty() || goes_on(word) || is_no_verb(word) {
            return false;
        }
        let says_no_object = object.is_empty()
            || goes_on(object)
            || says_how(object)
            || SAYS_WHERE_OR_WHEN.contains(&object);
        let has_an_object = self.span(verb + 1).is_some() || !says_no_object;
        ["it", "them"].contains(&object) || (describes(word) && (is_set_off || has_an_object))
    }

    fn next_in_the_list(&self, at: usize) -> Option<usize> {
        let next = (at + 1..self.tokens.len()).find(|later| self.span(*later).is_some())?;
        if self.tells_which_things(next) {
            return None;
        }
        let join = (at + 1..next).find(|between| JOINS.contains(&self.word(*between)));
        let forbids_on = |join| {
            let is_set_off = self.is_set_off(join) && !self.follows_a_comma_in_a_list(at);
            self.still_forbids(join, next, is_set_off, true)
        };
        if self.is_glue(at + 1..next) {
            let goes_on = if let Some(join) = join {
                forbids_on(join)
            } else {
                let is_an_aside = (at + 1..next).any(|it| self.tokens[it] == Token::Mark('('));
                let (_, after) = self.verb_after(next);
                !is_an_aside && (after.is_empty() || goes_on(after))
            };
            return goes_on.then_some(next);
        }
        let ends = self.past_what_it_is(at);
        let opens = ends + usize::from(self.tokens[ends] == Token::Mark(','));
        let is_another_deed = join == Some(opens)
            && next - opens <= 4
            && (opens + 1..next).all(|between| !self.word(between).is_empty())
            && forbids_on(opens);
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

    fn subject_across(&self, between: Range<usize>, ban: usize) -> Subject {
        if between
            .clone()
            .any(|at| SEPARATES_CLAUSES.contains(&self.word(at)))
        {
            return Subject::After;
        }
        let Some(condition) = between.rev().find(|at| starts_condition(self.word(*at))) else {
            return Subject::Both;
        };
        let begins = (0..condition)
            .rev()
            .find(|at| {
                self.is_a_mark(*at)
                    || SEPARATES_CLAUSES.contains(&self.word(*at))
                    || starts_condition(self.word(*at))
            })
            .map_or(0, |at| at + 1);
        let Some(first) = (begins..condition).find(|at| self.span(*at).is_some()) else {
            return Subject::Both;
        };
        let relative = (begins..condition)
            .find(|at| TELLS_WHICH.contains(&self.word(*at)))
            .unwrap_or(condition);
        let main = begins..relative;
        let request = (begins..first.min(relative))
            .any(|at| self.asks_at(at) || (at == begins && acts_on(self.word(at)).is_some()));
        let person = main.clone().any(|at| {
            let verb = self.word(at + 1);
            PEOPLE.contains(&self.word(at))
                && at + 1 < relative
                && !verb.is_empty()
                && !goes_on(verb)
        });
        if request || person {
            return Subject::After;
        }
        let has_verb = main
            .clone()
            .filter(|at| self.span(*at).is_some())
            .any(|at| {
                let (verb, word) = self.verb_after(at);
                verb < relative
                    && (BEGINS_ANOTHER_CLAUSE.contains(&word)
                        || (describes(word) && !is_no_verb(word) && !goes_on(word)))
            });
        if has_verb {
            let join = self.word_before(self.verb_begins(ban));
            return if JOINS.contains(&join) || join == "but" {
                Subject::Before
            } else {
                Subject::After
            };
        }
        let noun_phrase = begins == first
            || relative < condition
            || main.into_iter().any(|at| {
                let word = self.word(at);
                word.ends_with("ing") || SAYS_WHAT_IT_IS.contains(&word)
            });
        if noun_phrase {
            Subject::Before
        } else {
            Subject::Both
        }
    }

    fn before(&self, ban: usize) -> Option<Vec<usize>> {
        let mut governed = Vec::new();
        let mut nearest = ban;
        let mut joined = false;
        for at in (0..ban).rev() {
            let Some(span) = self.span(at) else {
                continue;
            };
            let between = at + 1..nearest;
            let has_a_mark = between.clone().any(|it| self.is_a_mark(it));
            joined |= between.clone().any(|it| JOINS.contains(&self.word(it)));
            let is_a_list = nearest < ban && joined && self.is_glue(between.clone());
            if has_a_mark && !is_a_list {
                break;
            }
            if nearest < ban {
                match self.subject_across(between, ban) {
                    Subject::After => break,
                    Subject::Before => {
                        governed.clear();
                        joined = false;
                    }
                    Subject::Both => {}
                }
            }
            if !self.tells_who_makes_them(at) {
                governed.push(span);
            }
            nearest = at;
        }
        (nearest < ban).then_some(governed)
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
        let done_to = acts_on(self.word(deed));
        if done_to.is_none() && self.word(deed) != "use" {
            return Vec::new();
        }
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

fn acts_on(verb: &str) -> Option<NameKind> {
    match verb {
        "edit" | "modify" | "touch" | "change" | "commit" | "delete" | "remove" | "move"
        | "rename" | "write" => Some(NameKind::Path),
        "run" | "execute" | "call" | "invoke" => Some(NameKind::Command),
        "set" | "export" | "define" | "override" => Some(NameKind::Variable),
        _ => None,
    }
}

fn starts_condition(word: &str) -> bool {
    SAYS_WHEN.contains(&word) || matches!(word, "when" | "if" | "unless")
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

fn is_no_verb(word: &str) -> bool {
    ["as", "this", "across"].contains(&word) || BEGINS_ANOTHER_CLAUSE.contains(&word)
}

#[cfg(test)]
mod tests {
    use super::{NameKind, asked_for, forbidden};

    type Reads = fn(&str, &[std::ops::Range<usize>], &[Option<NameKind>]) -> Vec<usize>;

    fn forbidden_in(text: &str) -> Vec<&str> {
        names_in(text, forbidden)
    }

    fn names_in(text: &str, reads: Reads) -> Vec<&str> {
        let ticks: Vec<usize> = text.match_indices('`').map(|(at, _)| at).collect();
        let spans: Vec<_> = ticks.chunks(2).map(|pair| pair[0] + 1..pair[1]).collect();
        let kinds: Vec<Option<NameKind>> = spans
            .iter()
            .map(|span| match &text[span.clone()] {
                name if name.contains('/') => Some(NameKind::Path),
                name if name.contains('_') => Some(NameKind::Variable),
                _ => Some(NameKind::Command),
            })
            .collect();
        reads(text, &spans, &kinds)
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
                "Run `make gen` because `gen/` must never be edited.",
                &["gen/"],
            ),
            ("Use `pnpm` because `npm` is not allowed.", &["npm"]),
            (
                "Use `pnpm` since `npm` and `yarn` are banned.",
                &["npm", "yarn"],
            ),
            ("We use `pnpm` so `npm` is forbidden.", &["npm"]),
            ("Use `pnpm` but `npm` isn't allowed.", &["npm"]),
            ("Use `pnpm` when `npm` is forbidden.", &["npm"]),
            ("Use `pnpm` if `npm` is banned.", &["npm"]),
            ("We use `pnpm` when `npm` is forbidden.", &["npm"]),
            ("Set `API_URL` if `BASE_URL` is forbidden.", &["BASE_URL"]),
            ("`pnpm` is required if `npm` is banned.", &["npm"]),
            (
                "`pnpm` is required because `npm` is deprecated and must not be used.",
                &["npm"],
            ),
            (
                "`pnpm` is required since `npm` is broken and must not be used.",
                &["npm"],
            ),
            ("Run `make setup` before `npm` is forbidden.", &["npm"]),
            ("Using `pnpm` when possible, `npm` is forbidden.", &["npm"]),
            (
                "`gen/` is overwritten when `make gen` runs and must never be edited.",
                &["gen/"],
            ),
            (
                "Files in `gen/` are rebuilt when you run `make gen` and must not be edited.",
                &["gen/"],
            ),
            (
                "`gen/` is written by `make gen` when `schema/` changes and must never be edited.",
                &["gen/"],
            ),
            (
                "Files in `gen/` created when you run `make gen` must not be edited.",
                &["gen/"],
            ),
            (
                "`pnpm-lock.yaml` changes after `pnpm install` runs and should not be edited.",
                &["pnpm-lock.yaml"],
            ),
            (
                "`gen/` is rebuilt if `make gen` runs but must not be edited.",
                &["gen/"],
            ),
            (
                "`gen/` is rebuilt when `make gen` runs or is forbidden in the release.",
                &["gen/"],
            ),
            (
                "`pnpm` is supported but `npm` is deprecated and must not be used.",
                &["npm"],
            ),
            (
                "Use `pnpm` for builds because `npm` is deprecated and is not allowed.",
                &["npm"],
            ),
            (
                "Run `make check` because `gen/` is rebuilt when `make gen` runs and must not be edited.",
                &["gen/"],
            ),
            (
                "Running `npm install` before `make setup` is not allowed.",
                &["npm install"],
            ),
            (
                "Running `make deploy` after `make test` fails is forbidden.",
                &["make deploy"],
            ),
            (
                "Running `make deploy` if `make test` fails is forbidden.",
                &["make deploy"],
            ),
            (
                "`gen/` is written by `make gen` and must never be edited.",
                &["gen/"],
            ),
            (
                "The `gen/` folder that `make gen` writes must not be edited.",
                &["gen/"],
            ),
            (
                "Files in `gen/` written by `make gen` must never be edited.",
                &["gen/"],
            ),
            (
                "The `gen/` folder which `make gen` writes must not be edited.",
                &["gen/"],
            ),
            (
                "Files in `gen/` that `make gen` writes must not be edited.",
                &["gen/"],
            ),
            ("`npm` followed by `yarn` is not allowed.", &["npm", "yarn"]),
            (
                "`A_B`, `C_D` and `E_F` should not be set.",
                &["A_B", "C_D", "E_F"],
            ),
            ("`A_B` must not appear in dev.", &["A_B"]),
            ("`npm` is not allowed here, use `pnpm`.", &["npm"]),
            ("`npm` isn't allowed here.", &["npm"]),
            ("`A_B` and `C_D` aren't permitted in dev.", &["A_B", "C_D"]),
            ("`npm` wasn\u{2019}t permitted.", &["npm"]),
            ("`A_B` and `C_D` weren't allowed.", &["A_B", "C_D"]),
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
            (
                "Never use `npm`, `pnpm`, or `yarn` workspaces.",
                &["npm", "pnpm", "yarn"],
            ),
            (
                "Never use `npm`, `pnpm`, or `yarn` workspaces here.",
                &["npm", "pnpm", "yarn"],
            ),
            (
                "Never edit `gen/`, `dist/`, or `make gen` overwrites your change.",
                &["gen/", "dist/"],
            ),
            (
                "Never use lockfiles, snapshots, or `yarn` workspaces.",
                &["yarn"],
            ),
            (
                "Never edit `gen/` and the files `make gen` writes.",
                &["gen/"],
            ),
            (
                "Never edit `gen/`, or the files the `make gen` command writes.",
                &["gen/"],
            ),
            (
                "Never edit `gen/` or anything `make gen` writes.",
                &["gen/"],
            ),
            (
                "`gen/` and the files `make gen` writes must not be edited.",
                &["gen/"],
            ),
            ("Never run the command `make gen` as root.", &["make gen"]),
            ("The command `npm` is not allowed.", &["npm"]),
            (
                "The script `make gen` writes `gen/` and must not be run.",
                &["make gen", "gen/"],
            ),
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
            ("After that never run `npm`.", &["npm"]),
            ("Note that you must not run `npm`.", &["npm"]),
            ("Commands that you must not run: `npm`", &["npm"]),
            ("Commands that are forbidden: `npm`", &["npm"]),
            (
                "`gen/` is a folder, `dist/` files which must not be edited.",
                &["dist/"],
            ),
            (
                "Run the tests that do not touch the database instead of `make test`.",
                &["make test"],
            ),
        ] {
            let mut found = forbidden_in(text);
            found.sort_by_key(|name| text.find(&format!("`{name}`")));
            assert_eq!(found, names, "{text}");
        }
    }

    #[test]
    fn a_condition_between_a_subject_and_its_ban_does_not_supply_the_subject() {
        for (text, name) in [
            (
                "Setting `API_URL` when running `make dev` is not allowed.",
                "API_URL",
            ),
            ("Using `npm` when running `make test` is forbidden.", "npm"),
            (
                "Editing files in `gen/` while `make gen` runs is not allowed.",
                "gen/",
            ),
            (
                "Files in `gen/` rebuilt when `make gen` runs must not be edited.",
                "gen/",
            ),
            (
                "Files in `gen/` that change when `make gen` runs must never be edited.",
                "gen/",
            ),
        ] {
            assert_eq!(forbidden_in(text), [name], "{text}");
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
            "Never edit the files `make gen` writes.",
            "Never edit the files `make gen` has written.",
            "Never edit the files `make gen` and `make docs` write.",
            "Never edit snapshots `make gen` writes.",
            "Never run the scripts `make gen` calls.",
            "The files `make gen` writes must not be edited.",
            "Files written by `make gen` are not allowed in `src/`.",
            "Files that `make gen` writes are not allowed in `src/`.",
            "Do not guess, run `make test`.",
            "If you do not set `A_B`, the server fails.",
            "`make dev` never sets `A_B`.",
            "Set `A_B` to avoid a slow start.",
            "Run `make test`, and never push to main.",
            "`npm` is not forbidden.",
            "`npm` isn't forbidden.",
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
            "Run the tests that do not touch the database: `make unit`",
            "Run the tests that don't touch the database: `make unit`",
            "Run the tests which never touch the database: `make unit`",
            "Run the tests that must never touch the database: `make unit`",
            "Run the tests that avoid the database: `make unit`",
            "Run the tests that are not allowed to touch the database: `make unit`",
            "Run the tests that do not touch the database and never start a server: `make unit`",
            "For those who do not have a database: `make unit`",
            "Run `make fmt` on files that must not be edited.",
        ] {
            assert_eq!(forbidden_in(text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_name_is_asked_for_only_where_the_sentence_tells_everyone_to_run_or_use_it() {
        for (text, names) in [
            ("Before you push, run `make check`.", &["make check"][..]),
            ("Run `make check` before you push.", &["make check"]),
            ("Run every test (`make test`).", &["make test"]),
            ("Run the tests before you push: `make test`", &["make test"]),
            (
                "You must run `make test` and `make lint`.",
                &["make test", "make lint"],
            ),
            ("Format it and run `make test`.", &["make test"]),
            ("Use `pnpm` instead of `npm`.", &["pnpm"]),
            ("Use `pnpm`, not `npm`.", &["pnpm"]),
            ("Use `pnpm` because `npm` is not allowed.", &["pnpm"]),
            ("Do not guess, run `make test`.", &["make test"]),
            ("Never edit `gen/`; run `make gen`.", &["make gen"]),
            (
                "Run `make gen`; files written by `make gen` must not be edited.",
                &["make gen"],
            ),
            ("Do not run `make test`.", &[]),
            ("Do not build the app and run `make test`.", &[]),
            ("Do not build, test or run `make test`.", &[]),
            ("Nobody should run `make test`.", &[]),
            ("If you run `make test`, it takes an hour.", &[]),
            ("CI runs `make test`.", &[]),
            ("You can run `make test`.", &[]),
            ("Only run `make test` when asked.", &[]),
            ("Run `make test` only when asked.", &[]),
            ("Run `make test` on CI, never locally.", &[]),
            ("Run without `make test`.", &[]),
            ("Use neither `npm` nor `yarn`.", &[]),
            ("Run `make test`?", &[]),
            ("If asked, run `make test`.", &[]),
            ("Run `make test` if asked.", &[]),
            ("Run `make test` when asked.", &[]),
            ("If the database is broken, run `make reset`.", &[]),
            ("Should the database break, run `make reset`.", &[]),
            ("Run `make reset`, if the database is broken.", &[]),
            ("If asked, stop the server; run `make reset`.", &[]),
            ("Run `make test` as needed.", &[]),
            ("Run the tests when asked: `make test`", &[]),
            ("Optionally, run `make test`.", &[]),
            (
                "Run `make test`; if it fails, run `make reset`.",
                &["make test"],
            ),
            (
                "Run `make test`, even if the change is small.",
                &["make test"],
            ),
            ("Run `make test` to see if it works.", &["make test"]),
            ("Once you are done, run `make test`.", &["make test"]),
            ("Use of `make test` is up to you.", &[]),
            ("`make test` runs the tests.", &[]),
        ] {
            assert_eq!(names_in(text, asked_for), names, "{text}");
        }
    }
}
