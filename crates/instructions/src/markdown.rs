use std::ops::Range;

use pulldown_cmark::{Event, Parser, Tag, TagEnd};

const OPENS: &str = "<!--";
const CLOSES: &str = "-->";

pub fn without_block_comments(text: &str) -> String {
    let mut kept = String::new();
    let mut from = 0;
    for comment in block_comments(text) {
        kept.push_str(&text[from..comment.start]);
        from = comment.end;
    }
    kept.push_str(&text[from..]);
    kept
}

fn block_comments(text: &str) -> Vec<Range<usize>> {
    let mut comments = Vec::new();
    for (event, block) in Parser::new(text).into_offset_iter() {
        if !matches!(event, Event::Start(Tag::HtmlBlock)) {
            continue;
        }
        let mut at = block.start;
        while let Some(opens) = text[at..block.end].find(OPENS) {
            let start = at + opens;
            let end = text[start..block.end]
                .find(CLOSES)
                .map_or(block.end, |closes| start + closes + CLOSES.len());
            comments.push(start..end);
            at = end;
        }
    }
    comments
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Section {
    pub line: usize,
    pub begins: String,
    pub words: usize,
    pub code_spans: Vec<String>,
}

struct Stretch {
    at: usize,
    of: usize,
}

pub fn sections(text: &str, counts_comments: bool) -> Vec<Section> {
    let mut sections = vec![Section::default()];
    let mut stretches = vec![Stretch { at: 0, of: 0 }];
    let mut under = 0;
    let mut items: Vec<usize> = Vec::new();
    for (event, at) in Parser::new(text).into_offset_iter() {
        let begins = match event {
            Event::Start(Tag::Heading { .. }) => items.is_empty(),
            Event::Start(Tag::Item) => true,
            _ => false,
        };
        if begins {
            let of = sections.len();
            sections.push(Section::default());
            stretches.push(Stretch { at: at.start, of });
            if matches!(event, Event::Start(Tag::Item)) {
                items.push(of);
            } else {
                under = of;
            }
        } else if matches!(event, Event::End(TagEnd::Item)) {
            items.pop();
            stretches.push(Stretch {
                at: at.end,
                of: items.last().copied().unwrap_or(under),
            });
        } else if let Event::Code(code) = event {
            let of = items.last().copied().unwrap_or(under);
            sections[of].code_spans.push(code.trim().to_owned());
        }
    }
    let comments = if counts_comments {
        Vec::new()
    } else {
        block_comments(text)
    };
    let ends = stretches
        .iter()
        .skip(1)
        .map(|next| next.at)
        .chain([text.len()]);
    for (stretch, end) in stretches.iter().zip(ends) {
        let section = &mut sections[stretch.of];
        for kept in without(stretch.at..end, &comments) {
            let written = &text[kept.clone()];
            section.words += written.split_whitespace().count();
            if section.begins.is_empty()
                && let Some(line) = written.lines().find(|line| !line.trim().is_empty())
            {
                let blank = written.len() - written.trim_start().len();
                section.line = text[..kept.start + blank].matches('\n').count() + 1;
                section.begins = line.trim().to_owned();
            }
        }
    }
    sections.retain(|section| section.words > 0);
    sections
}

fn without(whole: Range<usize>, left_out: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut kept = Vec::new();
    let mut from = whole.start;
    for out in left_out {
        if out.end <= from || out.start >= whole.end {
            continue;
        }
        kept.push(from..out.start.max(from));
        from = out.end.min(whole.end);
    }
    kept.push(from..whole.end);
    kept
}

pub fn first_paragraph(text: &str) -> &str {
    Parser::new(text)
        .into_offset_iter()
        .find(|(event, _)| matches!(event, Event::Start(Tag::Paragraph)))
        .map_or("", |(_, at)| text[at].trim())
}

pub fn imports(text: &str) -> Vec<String> {
    let text = without_block_comments(text);
    let code: Vec<Range<usize>> = Parser::new(&text)
        .into_offset_iter()
        .filter(|(event, _)| matches!(event, Event::Code(_) | Event::Start(Tag::CodeBlock(_))))
        .map(|(_, at)| at)
        .collect();
    let mut found = Vec::new();
    for (at, _) in text.match_indices('@') {
        let opens_a_word = text[..at]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        if !opens_a_word || code.iter().any(|code| code.contains(&at)) {
            continue;
        }
        let path = path_at(&text[at + 1..]);
        let path = path.split('#').next().unwrap_or_default();
        if !path.is_empty() {
            found.push(path.to_owned());
        }
    }
    found
}

fn path_at(text: &str) -> String {
    let mut path = String::new();
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '\\' && letters.peek() == Some(&' ') {
            path.push(' ');
            letters.next();
        } else if letter.is_whitespace() {
            break;
        } else {
            path.push(letter);
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::{first_paragraph, imports, sections, without_block_comments};

    #[test]
    fn each_heading_and_each_list_item_is_a_section_that_keeps_only_its_own_words() {
        let text = "before `a`\n\n# One `b`\n\ntext\n\n- item `c d`\n  goes on\n  - inner `e`\n\n  last of item\n- two\n\nafter `f`\n\n<!-- not here -->\n\n```\n# `no`\n- no\n```\n";
        let found: Vec<(usize, String, usize, String)> = sections(text, false)
            .into_iter()
            .map(|it| (it.line, it.begins, it.words, it.code_spans.join("|")))
            .collect();
        let section = |line, begins: &str, words, spans: &str| {
            (line, begins.to_owned(), words, spans.to_owned())
        };
        assert_eq!(
            found,
            [
                section(1, "before `a`", 2, "a"),
                section(3, "# One `b`", 12, "b|f"),
                section(7, "- item `c d`", 9, "c d"),
                section(9, "- inner `e`", 3, "e"),
                section(12, "- two", 2, ""),
            ]
        );
        let words = |counts| -> usize {
            let found = sections(text, counts);
            found.iter().map(|it| it.words).sum()
        };
        assert_eq!(words(true), text.split_whitespace().count());
        assert_eq!(
            words(false),
            without_block_comments(text).split_whitespace().count()
        );
    }

    #[test]
    fn an_import_is_a_path_after_an_at_sign_outside_code_and_comments() {
        let text = "@a.md and @docs/b\\ c.md#part, me@example.com `@no.md`\n\n- @~/d.md\n\n```\n@no.md\n```\n\n<!-- @no.md -->\n\n@e.md\n";
        assert_eq!(imports(text), ["a.md", "docs/b c.md", "~/d.md", "e.md"]);
    }

    #[test]
    fn only_block_comments_outside_code_are_dropped() {
        let text = "# A\n\n<!-- one\n\ntwo -->\n\nb <!-- kept -->\n\n```\n<!-- kept -->\n```\n";
        assert_eq!(
            without_block_comments(text),
            "# A\n\n\n\nb <!-- kept -->\n\n```\n<!-- kept -->\n```\n"
        );
        assert_eq!(first_paragraph(text), "b <!-- kept -->");
    }
}
