use std::collections::BTreeSet;
use std::ops::Range;

use crate::test_items::Word;

const STARTS_ITS_TEXT: [&str; 6] = ["arg", "args", "command", "command_in_world", "run", "spawn"];
const NAMES_A_FILE: [&str; 3] = ["from", "join", "new"];
const NO_CALL: [&str; 8] = ["as", "else", "if", "in", "let", "match", "return", "while"];
const PASSES_ITS_TEXT_ON: [&str; 2] = ["concat", "format"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Used {
    Value,
    Entry,
    NamesAFile,
    Started,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    HandedOver(Used),
    PassedOn,
    List,
    Apart,
    Neither,
}

struct Function<'a> {
    name: &'a str,
    parameters: Vec<&'a str>,
    body: Range<usize>,
}

enum Holds {
    Value(Range<usize>),
    Argument(usize, usize),
}

struct Binding<'a> {
    name: &'a str,
    holds: Holds,
    seen_in: Range<usize>,
}

pub struct Source<'a> {
    words: &'a [Word<'a>],
    ends: Vec<usize>,
    around: Vec<Option<usize>>,
    constant_functions: BTreeSet<&'a str>,
    functions: Vec<Function<'a>>,
    bindings: Vec<Binding<'a>>,
}

impl<'a> Source<'a> {
    pub fn new(words: &'a [Word<'a>]) -> Self {
        let mut ends = vec![words.len(); words.len()];
        let mut around = Vec::with_capacity(words.len());
        let mut open: Vec<usize> = Vec::new();
        for (at, word) in words.iter().enumerate() {
            if matches!(word.text, ")" | "]" | "}")
                && let Some(opened) = open.pop()
            {
                ends[opened] = at;
            }
            around.push(open.last().copied());
            if matches!(word.text, "(" | "[" | "{") {
                open.push(at);
            }
        }
        let constant_functions = words
            .windows(3)
            .filter(|three| three[0].text == "const" && three[1].text == "fn")
            .map(|three| three[2].text)
            .collect();
        let mut source = Source {
            words,
            ends,
            around,
            constant_functions,
            functions: Vec::new(),
            bindings: Vec::new(),
        };
        (source.functions, source.bindings) = source.functions_and_bindings();
        source
    }

    fn text(&self, at: usize) -> &'a str {
        self.words.get(at).map_or("", |word| word.text)
    }

    fn before(&self, at: usize, back: usize) -> &'a str {
        at.checked_sub(back).map_or("", |at| self.text(at))
    }

    fn next_outside_brackets(&self, from: usize, wanted: &[&str]) -> Option<usize> {
        let mut at = from;
        while at < self.words.len() {
            let text = self.text(at);
            if wanted.contains(&text) {
                return Some(at);
            }
            match text {
                "(" | "[" | "{" => at = self.ends[at] + 1,
                ")" | "]" | "}" => return None,
                _ => at += 1,
            }
        }
        None
    }

    fn outside_angles(&self, range: Range<usize>, wanted: &str) -> Vec<usize> {
        let mut found = Vec::new();
        let mut depth = 0usize;
        let mut at = range.start;
        while at < range.end {
            let text = self.text(at);
            if depth == 0 && text == wanted {
                found.push(at);
            }
            match text {
                "<" => depth += 1,
                ">" if self.before(at, 1) != "-" => depth = depth.saturating_sub(1),
                "(" | "[" | "{" => at = self.ends[at],
                _ => {}
            }
            at += 1;
        }
        found
    }

    fn parameters(&self, range: Range<usize>) -> Vec<&'a str> {
        let mut starts = vec![range.start];
        let commas = self.outside_angles(range.clone(), ",");
        starts.extend(commas.iter().map(|comma| comma + 1));
        let ends = commas.into_iter().chain([range.end]);
        starts
            .into_iter()
            .zip(ends)
            .map(|(start, end)| {
                let names = (start..end).take_while(|at| self.text(*at) != ":");
                names.last().map_or("", |at| self.text(at))
            })
            .collect()
    }

    fn function(&self, at: usize) -> Option<Function<'a>> {
        let signature = at + 2..self.words.len().min(at + 200);
        let opens = *self.outside_angles(signature, "(").first()?;
        let closes = self.ends[opens];
        let body = self.next_outside_brackets(closes + 1, &["{", ";"])?;
        (self.text(body) == "{").then(|| Function {
            name: self.text(at + 1),
            parameters: self.parameters(opens + 1..closes),
            body: body..self.ends[body],
        })
    }

    fn closure(&self, name: &'a str, value: &Range<usize>) -> Option<Function<'a>> {
        let opens = value.start + usize::from(self.text(value.start) == "move");
        if self.text(opens) != "|" {
            return None;
        }
        let closes = (opens + 1..value.end).find(|at| self.text(*at) == "|")?;
        Some(Function {
            name,
            parameters: self.parameters(opens + 1..closes),
            body: closes + 1..value.end,
        })
    }

    fn functions_and_bindings(&self) -> (Vec<Function<'a>>, Vec<Binding<'a>>) {
        let mut functions = Vec::new();
        let mut bindings = Vec::new();
        for at in 0..self.words.len() {
            let named = at + 1 + usize::from(self.text(at + 1) == "mut");
            let name = self.text(named);
            let is_named = matches!(self.text(named + 1), ":" | "=");
            match self.text(at) {
                "fn" => functions.extend(self.function(at)),
                "for" if self.text(named + 1) == "in" => {
                    let Some(body) = self.next_outside_brackets(named + 2, &["{"]) else {
                        continue;
                    };
                    bindings.push(Binding {
                        name,
                        holds: Holds::Value(named + 2..body),
                        seen_in: body..self.ends[body],
                    });
                }
                word @ ("let" | "const" | "static")
                    if is_named && !matches!(self.before(at, 1), "<" | ",") =>
                {
                    let Some(equals) = self
                        .next_outside_brackets(named + 1, &["=", ";"])
                        .filter(|equals| self.text(*equals) == "=")
                    else {
                        continue;
                    };
                    let Some(end) = self.next_outside_brackets(equals + 1, &[";"]) else {
                        continue;
                    };
                    let value = equals + 1..end;
                    functions.extend(self.closure(name, &value));
                    bindings.push(Binding {
                        name,
                        holds: Holds::Value(value),
                        seen_in: if word == "let" {
                            end..self.around[at].map_or(self.words.len(), |block| self.ends[block])
                        } else {
                            0..self.words.len()
                        },
                    });
                }
                _ => {}
            }
        }
        for (which, function) in functions.iter().enumerate() {
            for (argument, name) in function.parameters.iter().enumerate() {
                bindings.push(Binding {
                    name,
                    holds: Holds::Argument(which, argument),
                    seen_in: function.body.clone(),
                });
            }
        }
        (functions, bindings)
    }

    fn within(&self, at: usize) -> Within {
        let called = self.before(at, 1);
        match self.text(at) {
            "[" if called == "#" || called == "!" && self.before(at, 2) == "#" => {
                return Within::Neither;
            }
            "[" => return Within::List,
            "{" if matches!(called, "|" | "move" | "async") => return Within::Apart,
            "{" => return Within::Neither,
            _ => {}
        }
        if called == "!" {
            return if PASSES_ITS_TEXT_ON.contains(&self.before(at, 2)) {
                Within::PassedOn
            } else {
                Within::Apart
            };
        }
        let starts_as_a_function = called.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        if called != ">" && !starts_as_a_function || NO_CALL.contains(&called) {
            return Within::Neither;
        }
        let is_unqualified = !matches!(self.before(at, 2), ":" | "." | "fn");
        if is_unqualified && self.constant_functions.contains(called) {
            return Within::List;
        }
        let of = self.before(at, 4);
        if called == "from" && of == "String" {
            Within::PassedOn
        } else if STARTS_ITS_TEXT.contains(&called) || called == "new" && of.ends_with("Command") {
            Within::HandedOver(Used::Started)
        } else if NAMES_A_FILE.contains(&called) {
            Within::HandedOver(Used::NamesAFile)
        } else {
            Within::Apart
        }
    }

    fn argument(&self, opens: usize, at: usize) -> usize {
        let commas = (opens + 1..at)
            .filter(|word| self.text(*word) == "," && self.around[*word] == Some(opens))
            .count();
        commas + usize::from(self.before(opens, 2) == ".")
    }

    fn value_around(&self, at: usize) -> Option<usize> {
        self.bindings.iter().position(|binding| {
            matches!(&binding.holds, Holds::Value(value)
                if value.contains(&at) && self.around[value.start] == self.around[at])
        })
    }

    fn means(&self, at: usize, which: usize) -> bool {
        let name = self.bindings[which].name;
        let text = self.text(at);
        let names_it = if text.ends_with(['"', '#']) {
            text.contains(name) && names_put_into(text).any(|put| put == name)
        } else {
            text == name && self.before(at, 1) != "."
        };
        let nearest = || {
            self.bindings
                .iter()
                .enumerate()
                .filter(|(_, binding)| binding.name == name && binding.seen_in.contains(&at))
                .max_by_key(|(_, binding)| binding.seen_in.start)
        };
        names_it && nearest().is_some_and(|(nearest, _)| nearest == which)
    }

    fn is_ever(&self, wanted: Used, which: usize, followed: &mut BTreeSet<usize>) -> bool {
        followed.insert(which)
            && self.bindings[which]
                .seen_in
                .clone()
                .any(|at| self.means(at, which) && self.reaches(wanted, at, followed))
    }

    fn is_started_by_a_helper(
        &self,
        opens: usize,
        at: usize,
        followed: &mut BTreeSet<usize>,
    ) -> bool {
        let called = self.before(opens, 1);
        if self.text(opens) != "(" || self.functions.iter().all(|known| known.name != called) {
            return false;
        }
        let argument = self.argument(opens, at);
        (0..self.bindings.len()).any(|which| {
            matches!(self.bindings[which].holds, Holds::Argument(function, of)
                if of == argument && self.functions[function].name == called)
                && self.is_ever(Used::Started, which, followed)
        })
    }

    fn reaches(&self, wanted: Used, from: usize, followed: &mut BTreeSet<usize>) -> bool {
        let mut at = from;
        loop {
            if let Some(which) = self.value_around(at) {
                return self.is_ever(wanted, which, followed);
            }
            let Some(opens) = self.around[at] else {
                return false;
            };
            if wanted == Used::Started && self.is_started_by_a_helper(opens, at, followed) {
                return true;
            }
            match self.within(opens) {
                Within::HandedOver(used) => return used == wanted,
                Within::Apart => return false,
                Within::Neither | Within::List | Within::PassedOn => at = opens,
            }
        }
    }

    fn is_an_entry(&self, from: usize) -> bool {
        let mut at = from;
        while let Some(opens) = self.around[at] {
            match self.within(opens) {
                Within::List => return true,
                Within::Neither if self.value_around(at).is_none() => at = opens,
                _ => return false,
            }
        }
        false
    }

    pub fn used(&self, at: usize) -> Used {
        [Used::Started, Used::NamesAFile]
            .into_iter()
            .find(|wanted| self.reaches(*wanted, at, &mut BTreeSet::new()))
            .unwrap_or(if self.is_an_entry(at) {
                Used::Entry
            } else {
                Used::Value
            })
    }
}

fn names_put_into(literal: &str) -> impl Iterator<Item = &str> {
    literal
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split(['}', ':']).next())
}
