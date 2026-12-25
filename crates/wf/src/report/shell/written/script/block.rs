use std::ops::Range;

use super::{Script, Token};

const BEGINS_A_LOOP: [&str; 2] = ["for", "while"];
const DEFINES: &str = "def";
const BEGINS_A_BLOCK: [&str; 9] = [
    BEGINS_A_LOOP[0],
    BEGINS_A_LOOP[1],
    DEFINES,
    "if",
    "elif",
    "else",
    "try",
    "except",
    "finally",
];
const RUNS_AT_MOST_ONCE: [&str; 4] = ["if", "switch", "catch", "with"];
const MAY_RUN_AGAIN_IN_OTHER_LANGUAGES: [&str; 12] = [
    "while",
    "until",
    "for",
    "foreach",
    "each",
    "each_with_index",
    "times",
    "loop",
    "map",
    DEFINES,
    "sub",
    "function",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) range: Range<usize>,
    pub(super) may_run_again: bool,
    pub(super) runs_when_called: bool,
    pub(super) sets_anew: bool,
}

impl Block {
    fn runs_once(range: Range<usize>) -> Block {
        Block {
            range,
            may_run_again: false,
            runs_when_called: false,
            sets_anew: true,
        }
    }

    fn repeats(range: Range<usize>) -> Block {
        Block {
            may_run_again: true,
            ..Block::runs_once(range)
        }
    }

    fn is_called(range: Range<usize>) -> Block {
        Block {
            runs_when_called: true,
            ..Block::repeats(range)
        }
    }
}

pub(super) fn blocks_of(script: &Script) -> Vec<Block> {
    if script.is_python {
        return by_indent(script);
    }
    if script.is_node {
        return by_braces(script);
    }
    let whole = 0..script.tokens.len();
    let may_run_again = whole.clone().any(|at| {
        script
            .name_at(at)
            .is_some_and(|name| MAY_RUN_AGAIN_IN_OTHER_LANGUAGES.contains(&name))
    });
    let block = Block {
        sets_anew: false,
        ..Block::repeats(whole)
    };
    may_run_again.then_some(block).into_iter().collect()
}

fn by_indent(script: &Script) -> Vec<Block> {
    let is_a_new_line = |at: usize| matches!(script.tokens.get(at), Some(Token::NewLine { .. }));
    let mut lines: Vec<(usize, usize)> = vec![(0, 0)];
    for (at, token) in script.tokens.iter().enumerate() {
        if let Token::NewLine { indent } = token
            && script.opened_by[at].is_none()
            && !is_a_new_line(at + 1)
        {
            lines.push((at + 1, *indent));
        }
    }
    let mut blocks = Vec::new();
    for (nth, (begins, indent)) in lines.iter().enumerate() {
        let first = begins + usize::from(script.name_at(*begins) == Some("async"));
        let Some(name) = script
            .name_at(first)
            .filter(|name| BEGINS_A_BLOCK.contains(name))
        else {
            continue;
        };
        let ends = lines[nth + 1..]
            .iter()
            .find(|(_, next)| next <= indent)
            .map_or(script.tokens.len(), |(begins, _)| *begins);
        let range = *begins..ends;
        blocks.push(if BEGINS_A_LOOP.contains(&name) {
            Block::repeats(range)
        } else if name == DEFINES {
            Block::is_called(range)
        } else {
            Block::runs_once(range)
        });
    }
    blocks
}

fn by_braces(script: &Script) -> Vec<Block> {
    let is_a_new_line = |at: usize| matches!(script.tokens.get(at), Some(Token::NewLine { .. }));
    let next_after = |at: usize| (at + 1..script.tokens.len()).find(|at| !is_a_new_line(*at));
    let mut blocks = Vec::new();
    for at in 0..script.tokens.len() {
        if script.is_mark(at, "{") {
            if let Some(end) = script.partner[at] {
                blocks.push(in_braces(script, at, end));
            }
        } else if script.is_mark(at, "=>") {
            if let Some(next) = next_after(at).filter(|next| !script.is_mark(*next, "{")) {
                blocks.push(Block::is_called(at..end_of(script, next, false)));
            }
        } else if script
            .name_at(at)
            .is_some_and(|name| BEGINS_A_LOOP.contains(&name))
        {
            let head = at + 1 + usize::from(script.name_at(at + 1) == Some("await"));
            let body = script
                .partner
                .get(head)
                .copied()
                .flatten()
                .filter(|_| script.is_mark(head, "("))
                .and_then(next_after)
                .filter(|body| !script.is_mark(*body, "{") && !script.is_mark(*body, ";"));
            if let Some(body) = body {
                blocks.push(Block::repeats(at..end_of(script, body, true)));
            }
        }
    }
    blocks
}

fn in_braces(script: &Script, opens: usize, end: usize) -> Block {
    let before = (0..opens)
        .rev()
        .find(|at| !matches!(script.tokens[*at], Token::NewLine { .. }));
    let Some(before) = before else {
        return Block::runs_once(opens..end);
    };
    if script.is_mark(before, "=>") {
        return Block::is_called(before..end);
    }
    if script.name_at(before) == Some("do") {
        return Block::repeats(before..end);
    }
    let head = script.partner[before].filter(|_| script.is_mark(before, ")"));
    let Some(head) = head else {
        return Block::runs_once(opens..end);
    };
    let named = |back: usize| {
        let at = head.checked_sub(back)?;
        Some((at, script.name_at(at)?))
    };
    let keyword = match named(1) {
        Some((_, "await")) => named(2),
        keyword => keyword,
    };
    match keyword {
        Some((at, name)) if BEGINS_A_LOOP.contains(&name) => Block::repeats(at..end),
        Some((_, name)) if RUNS_AT_MOST_ONCE.contains(&name) => Block::runs_once(opens..end),
        _ => Block::is_called(head..end),
    }
}

fn end_of(script: &Script, begins: usize, is_a_statement: bool) -> usize {
    let mut at = begins;
    while at < script.tokens.len() {
        let ends = script.is_mark(at, ";")
            || [")", "]", "}"].iter().any(|mark| script.is_mark(at, mark))
            || (!is_a_statement && script.is_mark(at, ","))
            || (is_a_statement && matches!(script.tokens[at], Token::NewLine { .. }));
        if ends {
            break;
        }
        at = match script.partner[at] {
            Some(partner) if partner > at => partner + 1,
            _ => at + 1,
        };
    }
    at
}
