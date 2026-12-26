mod run;

use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use serde::Serialize;

pub use run::run;

const FENCES: [char; 2] = ['`', '~'];
const SHELLS: [&str; 2] = ["sh", "bash"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Runs,
    Fails,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub source: PathBuf,
    pub mark: Option<Mark>,
    language: String,
    code: String,
    at: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Counts {
    runs: usize,
    fails: usize,
    unmarked: usize,
}

impl Mark {
    const ALL: [Mark; 2] = [Mark::Runs, Mark::Fails];

    fn word(self) -> &'static str {
        match self {
            Mark::Runs => "runs",
            Mark::Fails => "fails",
        }
    }
}

impl fmt::Display for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

impl Block {
    fn shell(&self) -> Option<&str> {
        SHELLS
            .contains(&self.language.as_str())
            .then_some(&self.language)
    }

    pub fn fault(&self) -> Option<String> {
        let mark = self.mark.filter(|_| self.shell().is_none())?;
        Some(format!(
            "a block of {} is marked {mark}, and only one of {} can be run: write one of these, or leave out {mark}",
            self.language,
            SHELLS.join(" or "),
        ))
    }
}

impl Counts {
    pub fn of(blocks: &[Block]) -> Counts {
        let count = |mark| blocks.iter().filter(|block| block.mark == mark).count();
        Counts {
            runs: count(Some(Mark::Runs)),
            fails: count(Some(Mark::Fails)),
            unmarked: count(None),
        }
    }

    pub fn in_words(&self) -> Option<String> {
        (self.runs + self.fails + self.unmarked > 0).then(|| {
            format!(
                "{} marked runs, {} marked fails, {} with no mark, which nothing runs",
                self.runs, self.fails, self.unmarked
            )
        })
    }
}

pub fn blocks_in(source: &Path, text: &str, part: &Range<usize>) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut is_inside = false;
    for (event, at) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) if part.contains(&at.start) => {
                is_inside = true;
                let info = match &kind {
                    CodeBlockKind::Fenced(info) => info,
                    CodeBlockKind::Indented => "",
                };
                blocks.push(Block {
                    source: source.to_path_buf(),
                    mark: marked(info).map(|(mark, _)| mark),
                    language: info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    code: String::new(),
                    at: at.start,
                });
            }
            Event::End(TagEnd::CodeBlock) => is_inside = false,
            Event::Text(said) if is_inside => {
                if let Some(block) = blocks.last_mut() {
                    block.code.push_str(&said);
                }
            }
            _ => {}
        }
    }
    blocks
}

pub fn without_marks(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut copied = 0;
    for (event, at) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
        if !matches!(
            event,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)))
        ) {
            continue;
        }
        let line = text[at.start..].lines().next().unwrap_or_default();
        let info = line.trim_start().trim_start_matches(FENCES);
        if let Some((_, word)) = marked(info) {
            let info_starts_at = at.start + line.len() - info.len();
            kept.push_str(&text[copied..info_starts_at + word.start]);
            copied = info_starts_at + word.end;
        }
    }
    kept.push_str(&text[copied..]);
    kept
}

fn marked(info: &str) -> Option<(Mark, Range<usize>)> {
    let language = info.trim_start();
    let after = &language[language.find(char::is_whitespace)?..];
    let word = after.split_whitespace().next()?;
    let mark = Mark::ALL.into_iter().find(|mark| mark.word() == word)?;
    let from = info.len() - after.len();
    let to = info.len() - after.trim_start().len() + word.len();
    Some((mark, from..to))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "Do:\n\n```sh runs\na --b\n\nc\n```\n\n- Not:\n\n  ~~~ bash  fails title=x\n  d\n  ~~~\n\n> ```sh runs\n> e\n> ```\n\n```sh\nruns\n```\n\n```rust fails\nf\n```\n\n    sh runs\n\n````md\n```sh runs\n```\n````\n\n``` runs\n```\n";

    #[test]
    fn a_block_is_marked_by_the_word_after_its_language_alone() {
        let blocks = blocks_in(Path::new("a.md"), PAGE, &(0..PAGE.len()));
        let seen: Vec<_> = blocks
            .iter()
            .map(|it| (it.mark, it.language.as_str(), it.code.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (Some(Mark::Runs), "sh", "a --b\n\nc\n"),
                (Some(Mark::Fails), "bash", "d\n"),
                (Some(Mark::Runs), "sh", "e\n"),
                (None, "sh", "runs\n"),
                (Some(Mark::Fails), "rust", "f\n"),
                (None, "", "sh runs\n"),
                (None, "md", "```sh runs\n```\n"),
                (None, "runs", ""),
            ]
        );
        assert_eq!(blocks.iter().filter_map(Block::fault).count(), 1);
        let counts = Counts::of(&blocks);
        assert_eq!((counts.runs, counts.fails, counts.unmarked), (2, 2, 4));
        let first = PAGE.find("- Not").unwrap();
        assert_eq!(blocks_in(Path::new("a.md"), PAGE, &(0..first)).len(), 1);
    }

    #[test]
    fn only_the_marks_leave_the_text() {
        let expected = PAGE
            .replacen("```sh runs\na", "```sh\na", 1)
            .replace("bash  fails title", "bash title")
            .replace("> ```sh runs", "> ```sh")
            .replace("rust fails", "rust");
        assert_eq!(without_marks(PAGE), expected);
        assert_eq!(without_marks(&expected), expected);
    }
}
