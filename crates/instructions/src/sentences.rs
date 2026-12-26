use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::files::Files;
use crate::paths::{below, file_name, parent};
use crate::{App, NotCounted, Part, Reading, When, front, reading};

const GUIDES: &str = "guides";
const GUIDE_FENCE: &str = "+++";
const BETWEEN_CELLS: &str = " | ";
const ENDS_NO_SENTENCE: [&str; 4] = ["e.g.", "i.e.", "vs.", "cf."];
const EVERY_APP: [App; 3] = [App::ClaudeCode, App::Codex, App::Cursor];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    pub line: usize,
    pub text: String,
    pub code_spans: Vec<Range<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeBlock {
    pub line: usize,
    pub language: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Passage {
    Sentence(Sentence),
    CodeBlock(CodeBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worded {
    pub path: String,
    pub is_a_guide: bool,
    pub sentences: Vec<Sentence>,
    readings: Vec<Reading>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InSentences {
    pub top: String,
    pub repository_files: BTreeSet<String>,
    pub files: Vec<Worded>,
    pub not_counted: Vec<NotCounted>,
}

pub fn in_sentences(folder: &Path) -> anyhow::Result<InSentences> {
    let files = Files::of(folder)?;
    let found = reading::read(&files);
    let mut not_counted = found.not_counted;
    let mut worded: Vec<Worded> = found
        .files
        .into_iter()
        .map(|file| {
            let text = found.texts.get(&file.path).map_or("", String::as_str);
            Worded {
                is_a_guide: false,
                sentences: sentences(text, front::split(text).1),
                readings: file.readings,
                path: file.path,
            }
        })
        .collect();
    for path in files.names().filter(|path| may_be_a_guide(path)) {
        if !files.has(path) || worded.iter().any(|file| file.path == path) {
            continue;
        }
        let why = match files.text(path) {
            Err(why) => why,
            Ok(text) => match body_of_a_guide(&text) {
                None => continue,
                Some(body) if body.trim().is_empty() => String::from(
                    "this guide has no text of its own, and the document it names is not read here",
                ),
                Some(body) => {
                    worded.push(Worded {
                        path: path.to_owned(),
                        is_a_guide: true,
                        sentences: sentences(&text, body),
                        readings: Vec::new(),
                    });
                    continue;
                }
            },
        };
        not_counted.push(NotCounted {
            path: path.to_owned(),
            why,
        });
    }
    Ok(InSentences {
        top: files.top().display().to_string(),
        repository_files: files.names().map(str::to_owned).collect(),
        files: worded,
        not_counted,
    })
}

fn may_be_a_guide(path: &str) -> bool {
    path.ends_with(".md") && file_name(parent(path)) == GUIDES
}

fn body_of_a_guide(text: &str) -> Option<&str> {
    let (front, rest) = text
        .strip_prefix(GUIDE_FENCE)?
        .split_once(&format!("\n{GUIDE_FENCE}"))?;
    let has_a_cue = front.lines().any(|line| {
        line.strip_prefix("cue")
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    has_a_cue.then(|| rest.split_once('\n').map_or("", |(_, body)| body))
}

impl Worded {
    pub fn apps(&self) -> Vec<App> {
        self.apps_that_read_both(self)
    }

    pub fn apps_that_read_both(&self, other: &Worded) -> Vec<App> {
        let is_seen = |app: App| {
            self.moments(app).any(|one| {
                other
                    .moments(app)
                    .any(|another| one_session_has(one, another))
            })
        };
        EVERY_APP.into_iter().filter(|app| is_seen(*app)).collect()
    }

    fn moments(&self, app: App) -> impl Iterator<Item = &When> {
        self.readings
            .iter()
            .filter(move |reading| reading.app == app && reading.part == Part::Text)
            .map(|reading| &reading.when)
            .filter(|when| !matches!(when, When::NotRead { .. }))
            .chain(self.is_a_guide.then_some(&When::EverySession))
    }
}

fn one_session_has(one: &When, another: &When) -> bool {
    match (one, another) {
        (When::StartedInFolder { folder: one }, When::StartedInFolder { folder: another }) => {
            one == another || below(one, another).is_some() || below(another, one).is_some()
        }
        _ => true,
    }
}

#[derive(Default)]
struct Block {
    text: String,
    code_spans: Vec<Range<usize>>,
    pieces: Vec<(usize, usize)>,
}

fn sentences(whole: &str, body: &str) -> Vec<Sentence> {
    let only_a_sentence = |passage| match passage {
        Passage::Sentence(sentence) => Some(sentence),
        Passage::CodeBlock(_) => None,
    };
    let passages = passages_of(whole, body).into_iter();
    passages.filter_map(only_a_sentence).collect()
}

pub fn passages(text: &str) -> Vec<Passage> {
    passages_of(text, front::split(text).1)
}

fn passages_of(whole: &str, body: &str) -> Vec<Passage> {
    let before = whole.len() - body.len();
    let mut passages = Vec::new();
    let mut block = Block::default();
    let mut code: Option<CodeBlock> = None;
    for (event, at) in Parser::new_ext(body, Options::ENABLE_TABLES).into_offset_iter() {
        let at = at.start + before;
        match event {
            Event::Text(text) => match &mut code {
                None => block.add(&text, at),
                Some(code) => {
                    if code.text.is_empty() {
                        code.line = line_at(whole, at);
                    }
                    code.text.push_str(&text);
                }
            },
            Event::Code(code) => {
                block.add("`", at);
                let start = block.text.len();
                block.text.push_str(code.trim());
                block.code_spans.push(start..block.text.len());
                block.text.push('`');
            }
            Event::SoftBreak | Event::HardBreak => block.text.push(' '),
            Event::End(TagEnd::TableCell) => block.text.push_str(BETWEEN_CELLS),
            Event::Start(Tag::CodeBlock(kind)) => {
                block.end(whole, &mut passages);
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split([' ', ',', '{']).next(),
                    CodeBlockKind::Indented => None,
                };
                code = Some(CodeBlock {
                    line: line_at(whole, at),
                    language: language.unwrap_or_default().to_lowercase(),
                    text: String::new(),
                });
            }
            Event::End(TagEnd::CodeBlock) => {
                passages.extend(code.take().map(Passage::CodeBlock));
            }
            Event::Start(
                Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::Item
                | Tag::List(_)
                | Tag::BlockQuote(_),
            )
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::TableHead
                | TagEnd::TableRow,
            ) => block.end(whole, &mut passages),
            _ => {}
        }
    }
    block.end(whole, &mut passages);
    passages
}

fn line_at(whole: &str, at: usize) -> usize {
    whole[..at].matches('\n').count() + 1
}

impl Block {
    fn add(&mut self, text: &str, at: usize) {
        self.pieces.push((self.text.len(), at));
        self.text.push_str(text);
    }

    fn end(&mut self, whole: &str, passages: &mut Vec<Passage>) {
        let block = std::mem::take(self);
        let mut from = 0;
        for end in block.ends() {
            let written = &block.text[from..end];
            let start = from + (written.len() - written.trim_start().len());
            let text = written.trim().trim_end_matches(BETWEEN_CELLS.trim_end());
            from = end;
            if text.is_empty() {
                continue;
            }
            let piece = block.pieces.iter().rfind(|(begins, _)| *begins <= start);
            let at = piece.map_or(0, |(_, at)| *at);
            passages.push(Passage::Sentence(Sentence {
                line: line_at(whole, at),
                text: text.trim_end().to_owned(),
                code_spans: block
                    .code_spans
                    .iter()
                    .filter(|span| (start..end).contains(&span.start))
                    .map(|span| span.start - start..span.end - start)
                    .collect(),
            }));
        }
    }

    fn ends(&self) -> Vec<usize> {
        let mut ends: Vec<usize> = self
            .text
            .match_indices(['.', '!', '?'])
            .filter(|(at, _)| !self.code_spans.iter().any(|span| span.contains(at)))
            .filter_map(|(at, mark)| {
                let end = at + mark.len();
                let rest = &self.text[end..];
                let closed = rest.trim_start_matches([')', '"', '\'', '\u{201d}', '\u{2019}']);
                let last_word = self.text[..end].rsplit([' ', '(']).next()?;
                let is_one = closed.starts_with(char::is_whitespace)
                    && !ENDS_NO_SENTENCE.contains(&last_word.to_lowercase().as_str());
                is_one.then_some(end + rest.len() - closed.len())
            })
            .collect();
        ends.push(self.text.len());
        ends
    }
}

#[cfg(test)]
mod tests {
    use super::{CodeBlock, Passage, body_of_a_guide, passages, sentences};

    #[test]
    fn a_sentence_ends_at_its_mark_or_with_its_block_and_keeps_its_line_and_code_spans() {
        let text = "---\na: b\n---\n# Use `a.b c`\n\n**Never** set `X. Y`,\ne.g. here (or there.) Then\n[go](x.md) on!\n- one\n  - two `z`\n\n| `t` | never |\n|---|---|\n| `u` | no. Yes |\n\n```\n`not here`.\n```\n";
        let found: Vec<(usize, String, Vec<String>)> = sentences(text, crate::front::split(text).1)
            .into_iter()
            .map(|it| {
                let spans = it
                    .code_spans
                    .iter()
                    .map(|at| it.text[at.clone()].to_owned());
                (it.line, it.text.clone(), spans.collect())
            })
            .collect();
        let sentence = |line, text: &str, spans: &[&str]| {
            let spans = spans.iter().map(|it| String::from(*it)).collect();
            (line, text.to_owned(), spans)
        };
        assert_eq!(
            found,
            [
                sentence(4, "Use `a.b c`", &["a.b c"]),
                sentence(6, "Never set `X. Y`, e.g. here (or there.)", &["X. Y"]),
                sentence(7, "Then go on!", &[]),
                sentence(9, "one", &[]),
                sentence(10, "two `z`", &["z"]),
                sentence(12, "`t` | never", &["t"]),
                sentence(14, "`u` | no.", &["u"]),
                sentence(14, "Yes", &[]),
            ]
        );
    }

    #[test]
    fn a_code_block_keeps_its_place_its_language_and_the_line_it_begins_at() {
        let found = passages("---\na: b\n---\nRun:\n\n```SH runs\na\n\nb\n```\n\n    c\n");
        let block = |line, language: &str, text: &str| {
            Passage::CodeBlock(CodeBlock {
                line,
                language: language.to_owned(),
                text: text.to_owned(),
            })
        };
        assert!(matches!(&found[0], Passage::Sentence(it) if it.text == "Run:"));
        assert_eq!(
            found[1..],
            [block(7, "sh", "a\n\nb\n"), block(12, "", "c\n")]
        );
    }

    #[test]
    fn a_guide_has_a_cue_between_its_fences() {
        assert_eq!(
            body_of_a_guide("+++\ncue = \"a\"\n+++\nBody.\n"),
            Some("Body.\n")
        );
        for other in [
            "",
            "a",
            "+++\ntitle = \"a\"\n+++\nPage.\n",
            "+++\ncue = \"a\"\n",
        ] {
            assert_eq!(body_of_a_guide(other), None, "{other}");
        }
    }
}
