use std::ops::Range;

use pulldown_cmark::{Event, Parser, Tag};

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
    use super::{first_paragraph, imports, without_block_comments};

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
