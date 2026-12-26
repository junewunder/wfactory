use std::collections::BTreeSet;

use instructions::{NameKind, Passage, Sentence, asked_for, forbidden};

use super::blocks::{Typed, typed_in};
use super::texts::Guide;
use super::{program, programs_in, programs_run};
use crate::ci::{Job, What};
use crate::files::Files;
use crate::judge::Index;
use crate::{Advice, Said, paths, tools};

const SAYS_TO_RUN: [&str; 4] = ["run", "running", "rerun", "execute"];
const SAYS_IT_IS_RUN: [&str; 10] = [
    "run", "runs", "running", "rerun", "execute", "use", "using", "invoke", "instead", "avoid",
];
const STANDS_BETWEEN: [&str; 4] = ["the", "a", "command", "script"];
const RUN_BY_THEMSELVES: [&str; 5] = ["sh", "bash", "py", "rb", "pl"];
const WORDS_OF_A_LANGUAGE: [&str; 38] = [
    "abstract",
    "as",
    "async",
    "await",
    "catch",
    "class",
    "const",
    "def",
    "default",
    "delete",
    "else",
    "enum",
    "export",
    "extends",
    "extern",
    "final",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "if",
    "impl",
    "import",
    "interface",
    "let",
    "match",
    "mut",
    "new",
    "package",
    "private",
    "pub",
    "public",
    "return",
    "static",
    "struct",
    "type",
    "var",
];
const JOIN_CODE: [&str; 9] = ["=", "==", "=>", "->", ":=", "+", "{", "}", "?"];

pub struct Mention {
    pub said: Said,
    pub directory: String,
    pub needs: Vec<String>,
}

pub struct Programs(BTreeSet<String>);

impl Programs {
    pub fn seen_in(scripts: &Index<'_>, jobs: &[Job], guides: &[Guide]) -> Programs {
        let declared = scripts
            .entries()
            .iter()
            .flat_map(|entry| entry.declared.runs.iter().chain([&entry.declared.command]))
            .map(String::as_str);
        let in_ci = jobs
            .iter()
            .flat_map(|job| &job.steps)
            .filter_map(|step| match &step.what {
                What::Command { command, .. } => Some(command.as_str()),
                What::Action { .. } => None,
            });
        let mut seen = programs_in(declared.chain(in_ci));
        for passage in guides.iter().flat_map(|guide| &guide.passages) {
            match passage {
                Passage::CodeBlock(block) => {
                    let typed = typed_in(block);
                    seen.extend(programs_in(typed.iter().map(|it| it.command.as_str())));
                }
                Passage::Sentence(sentence) => {
                    let spans = Span::all_in(sentence);
                    let run = spans
                        .iter()
                        .filter(|span| span.follows_run && span.reads_as_a_command());
                    seen.extend(programs_in(run.map(|span| span.text)));
                }
            }
        }
        Programs(seen)
    }

    fn has(&self, program: &str) -> bool {
        self.0.contains(program)
    }
}

pub fn of(guide: &Guide, files: &Files, programs: &Programs) -> Vec<Mention> {
    let mut mentions = Vec::new();
    let mut before: Option<&Sentence> = None;
    for passage in &guide.passages {
        match passage {
            Passage::Sentence(sentence) => {
                mentions.extend(in_a_sentence(guide, sentence, files, programs));
                before = Some(sentence).filter(|sentence| sentence.text.ends_with(':'));
            }
            Passage::CodeBlock(block) => {
                let mut directory = guide.directory.clone();
                let introduction = before.take();
                for typed in typed_in(block) {
                    if let Some(to) = typed.command.strip_prefix("cd ")
                        && let Some(to) = paths::joined(&directory, to.trim())
                        && files.is_there(&to)
                    {
                        directory = to;
                        continue;
                    }
                    let (sentence, advice) = said_of_a_line(&typed, introduction);
                    mentions.push(Mention {
                        needs: left_to_fill_in(&typed.command),
                        said: Said {
                            file: guide.file.clone(),
                            line: typed.line,
                            command: typed.command,
                            sentence,
                            advice,
                        },
                        directory: directory.clone(),
                    });
                }
            }
        }
    }
    mentions
}

type Reads = fn(&str, &[std::ops::Range<usize>], &[Option<NameKind>]) -> Vec<usize>;

fn is_said_of(command: &str, introduction: &str, reads: Reads) -> bool {
    let introduction = introduction.trim_end().trim_end_matches([':', '.']);
    let text = format!("{introduction}: `{command}`");
    let span = text.len() - 1 - command.len()..text.len() - 1;
    !reads(&text, &[span], &[Some(NameKind::Command)]).is_empty()
}

fn said_of_a_line(
    typed: &Typed,
    introduction: Option<&Sentence>,
) -> (Option<String>, Option<Advice>) {
    let command = &typed.command;
    let comment = typed.comment.as_deref();
    if let Some(comment) = comment.filter(|comment| is_said_of(command, comment, forbidden)) {
        return (Some(comment.to_owned()), Some(Advice::Discouraged));
    }
    let Some(introduction) = introduction.map(|sentence| sentence.text.as_str()) else {
        return (comment.map(str::to_owned), None);
    };
    let goes_with_the_comment =
        || comment.is_none_or(|comment| is_said_of(command, &format!("Run {comment}"), asked_for));
    let advice = if is_said_of(command, introduction, forbidden) {
        Some(Advice::Discouraged)
    } else if is_said_of(command, introduction, asked_for) && goes_with_the_comment() {
        Some(Advice::Recommended)
    } else {
        None
    };
    (Some(introduction.to_owned()), advice)
}

struct Span<'a> {
    text: &'a str,
    follows_run: bool,
}

impl<'a> Span<'a> {
    fn all_in(sentence: &'a Sentence) -> Vec<Span<'a>> {
        let spans = sentence.code_spans.iter();
        spans
            .map(|at| {
                let text = &sentence.text[at.clone()];
                let before = sentence.text[..at.start]
                    .trim_end_matches('`')
                    .to_lowercase();
                let last = before
                    .split_whitespace()
                    .rev()
                    .find(|word| !STANDS_BETWEEN.contains(word));
                Span {
                    text: text.strip_prefix("$ ").unwrap_or(text).trim(),
                    follows_run: last.is_some_and(|word| SAYS_TO_RUN.contains(&word)),
                }
            })
            .collect()
    }

    fn has_several_words(&self) -> bool {
        self.text.contains(char::is_whitespace)
    }

    fn reads_as_a_command(&self) -> bool {
        let ran = programs_run(self.text, None);
        let is_a_program = |words: &[String]| {
            let Some(first) = words
                .iter()
                .find(|word| word.starts_with("./") || !word.contains('='))
            else {
                return false;
            };
            first.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
                && !first.starts_with("..")
                && !first.ends_with(['/', '.'])
                && first
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./@+".contains(c))
        };
        let is_code = self.text.contains("()")
            || self.text.ends_with([';', '{', ','])
            || self
                .text
                .split_whitespace()
                .any(|word| JOIN_CODE.contains(&word))
            || self
                .text
                .split_whitespace()
                .next()
                .is_none_or(|first| WORDS_OF_A_LANGUAGE.contains(&first));
        !is_code && !ran.is_empty() && ran.iter().all(|ran| is_a_program(&ran.words))
    }

    fn may_be_run(&self, guide: &Guide, files: &Files) -> bool {
        let first = self.text.split_whitespace().next().unwrap_or_default();
        if !first.contains('/') {
            let is_a_file = !self.has_several_words()
                && (first.contains('.')
                    || paths::joined(&guide.directory, first).is_some_and(|at| files.has(&at)));
            return !is_a_file;
        }
        let name = paths::file_name(first);
        let runs_by_itself = match name.rsplit_once('.') {
            None => true,
            Some((_, ending)) => RUN_BY_THEMSELVES.contains(&ending),
        };
        let is_there = paths::upward(&guide.directory)
            .filter_map(|directory| paths::joined(directory, first))
            .any(|path| files.has(&path));
        runs_by_itself
            && (is_there || first.starts_with("./"))
            && (self.has_several_words() || self.follows_run)
    }
}

fn in_a_sentence(
    guide: &Guide,
    sentence: &Sentence,
    files: &Files,
    programs: &Programs,
) -> Vec<Mention> {
    let spans = Span::all_in(sentence);
    let may_be_one: Vec<bool> = spans
        .iter()
        .map(|span| span.reads_as_a_command() && span.may_be_run(guide, files))
        .collect();
    let is_seen = |span: &Span<'_>| {
        let ran = programs_run(span.text, None);
        let mut ran = ran.iter().filter_map(|ran| program(&ran.words));
        ran.any(|program| {
            programs.has(program) || (span.has_several_words() && tools::is_one(program))
        })
    };
    let is_known = |at: usize| may_be_one[at] && (spans[at].follows_run || is_seen(&spans[at]));
    let kinds: Vec<Option<NameKind>> = (0..spans.len())
        .map(|at| {
            let is_one = is_known(at) || (may_be_one[at] && spans[at].has_several_words());
            if is_one {
                Some(NameKind::Command)
            } else {
                spans[at]
                    .text
                    .contains(['/', '.'])
                    .then_some(NameKind::Path)
            }
        })
        .collect();
    let banned = forbidden(&sentence.text, &sentence.code_spans, &kinds);
    let asked = asked_for(&sentence.text, &sentence.code_spans, &kinds);
    let is_marked = |at: usize| banned.contains(&at) || asked.contains(&at);
    let says_it_is_run = says_something_is_run(sentence);
    let one_marked_is_known = (0..spans.len()).any(|at| is_marked(at) && is_known(at));
    let is_listed = |at: usize| {
        let span = &spans[at];
        if span.has_several_words() {
            is_known(at) || (may_be_one[at] && is_marked(at) && says_it_is_run)
        } else {
            may_be_one[at]
                && (span.follows_run || (is_marked(at) && says_it_is_run && one_marked_is_known))
        }
    };
    (0..spans.len())
        .filter(|at| is_listed(*at))
        .map(|at| Mention {
            needs: left_to_fill_in(spans[at].text),
            said: Said {
                file: guide.file.clone(),
                line: sentence.line,
                command: spans[at].text.to_owned(),
                sentence: Some(sentence.text.clone()),
                advice: if banned.contains(&at) {
                    Some(Advice::Discouraged)
                } else {
                    asked.contains(&at).then_some(Advice::Recommended)
                },
            },
            directory: guide.directory.clone(),
        })
        .collect()
}

fn says_something_is_run(sentence: &Sentence) -> bool {
    let mut from = 0;
    let mut outside = String::new();
    for span in &sentence.code_spans {
        outside.push_str(&sentence.text[from..span.start]);
        from = span.end;
    }
    outside.push_str(&sentence.text[from..]);
    outside
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| SAYS_IT_IS_RUN.contains(&word))
}

fn left_to_fill_in(command: &str) -> Vec<String> {
    let is_a_placeholder = |word: &&str| {
        let is_enclosed = [('<', '>'), ('[', ']'), ('{', '}')]
            .iter()
            .any(|(opens, closes)| {
                word.split_once(*opens)
                    .and_then(|(_, rest)| rest.split_once(*closes))
                    .is_some_and(|(name, _)| {
                        name.starts_with(|c: char| c.is_ascii_alphabetic()) && !name.contains(',')
                    })
            });
        let is_in_capitals = word.len() > 1
            && word
                .chars()
                .all(|c| c.is_ascii_uppercase() || "_-".contains(c))
            && word.contains(|c: char| c.is_ascii_uppercase())
            && !word.starts_with('-');
        is_enclosed || is_in_capitals || ["...", "\u{2026}"].contains(word)
    };
    command
        .split_whitespace()
        .filter(is_a_placeholder)
        .map(str::to_owned)
        .collect()
}
