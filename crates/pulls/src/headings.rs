use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use regex::{Captures, Regex};

const SENTINEL: &str = "<!-- the text before this is closed -->";

static COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").ok());
static DETAILS: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<(/?)details\b").ok());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: HeadingLevel,
    pub says: String,
    pub at: Range<usize>,
}

fn holds_blocks(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::BlockQuote(_) | Tag::List(_) | Tag::Item | Tag::FootnoteDefinition(_)
    )
}

pub fn headings(text: &str) -> Vec<Heading> {
    let mut headings = Vec::new();
    let mut inside = 0_usize;
    let mut open: Option<Heading> = None;
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    for (event, at) in Parser::new_ext(text, options).into_offset_iter() {
        match event {
            Event::Start(tag) if holds_blocks(&tag) => inside += 1,
            Event::End(TagEnd::BlockQuote(_))
            | Event::End(TagEnd::List(_) | TagEnd::Item | TagEnd::FootnoteDefinition) => {
                inside = inside.saturating_sub(1);
            }
            Event::Start(Tag::Heading { level, .. }) if inside == 0 => {
                open = Some(Heading {
                    level,
                    says: String::new(),
                    at,
                });
            }
            Event::End(TagEnd::Heading(_)) => headings.extend(open.take()),
            Event::Text(said) | Event::Code(said) => {
                if let Some(open) = &mut open {
                    open.says.push_str(&said);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(open) = &mut open {
                    open.says.push(' ');
                }
            }
            _ => {}
        }
    }
    headings
        .into_iter()
        .map(|heading| Heading {
            says: heading
                .says
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            ..heading
        })
        .filter(|heading| !heading.says.is_empty())
        .collect()
}

pub fn is_named(heading: &str, named: &str) -> bool {
    let plain = |text: &str| {
        let words: Vec<&str> = text
            .trim()
            .trim_start_matches('#')
            .split_whitespace()
            .collect();
        words.join(" ").trim_end_matches(':').to_lowercase()
    };
    plain(heading) == plain(named)
}

pub fn without_comments(text: &str) -> Cow<'_, str> {
    match COMMENT.as_ref() {
        Some(comment) => comment.replace_all(text, ""),
        None => Cow::Borrowed(text),
    }
}

pub fn comments(text: &str) -> impl Iterator<Item = &str> {
    COMMENT
        .iter()
        .flat_map(|comment| comment.find_iter(text))
        .map(|found| found.as_str())
}

pub fn without_the_comments_of<'t>(text: &'t str, template: &str) -> Cow<'t, str> {
    let words = |comment: &str| comment.split_whitespace().collect::<Vec<_>>().join(" ");
    let hints: BTreeSet<String> = comments(template).map(words).collect();
    match COMMENT.as_ref() {
        Some(comment) => comment.replace_all(text, |found: &Captures<'_>| {
            let whole = &found[0];
            match hints.contains(&words(whole)) {
                true => String::new(),
                false => whole.to_owned(),
            }
        }),
        None => Cow::Borrowed(text),
    }
}

pub fn before_the_first_heading(text: &str) -> &str {
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let starts = match Parser::new_ext(text, options).into_offset_iter().next() {
        Some((Event::Start(Tag::MetadataBlock(_)), at)) => at.end,
        _ => 0,
    };
    let ends = headings(text)
        .first()
        .map_or(text.len(), |first| first.at.start);
    text.get(starts..ends).unwrap_or_default()
}

pub fn swallows_what_follows(text: &str) -> bool {
    let whole = format!("{text}\n\n{SENTINEL}\n");
    let starts = text.len() + 2;
    let mut inside = 0_usize;
    let mut seen = false;
    for (event, at) in Parser::new(&whole).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) if at.start == starts => seen = inside == 0,
            Event::Start(tag) if holds_blocks(&tag) => inside += 1,
            Event::End(
                TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::FootnoteDefinition,
            ) => inside = inside.saturating_sub(1),
            _ => {}
        }
    }
    let open_details = DETAILS.as_ref().map_or(0, |details| {
        details
            .captures_iter(text)
            .fold(0_i32, |open, found| match &found[1] {
                "/" => (open - 1).max(0),
                _ => open + 1,
            })
    });
    !seen || open_details > 0
}

pub fn prose(text: &str) -> String {
    let mut said = String::new();
    let mut in_code = false;
    for event in Parser::new(text) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => in_code = true,
            Event::End(TagEnd::CodeBlock) => in_code = false,
            Event::Text(words) if !in_code => said.push_str(&words),
            Event::Code(_) => said.push('`'),
            Event::SoftBreak | Event::HardBreak | Event::End(_) => said.push(' '),
            _ => {}
        }
    }
    said
}

#[cfg(test)]
mod tests {
    use super::{headings, swallows_what_follows};

    #[test]
    fn only_a_heading_a_reader_sees_at_the_top_level_counts() {
        let text = "Intro\n\n## What <!-- hint -->\n\n<!--\n## Not this\n-->\n\n```\n# nor this\n```\n\n> ## nor that\n\nWhy\n---\n";
        let says: Vec<String> = headings(text).into_iter().map(|one| one.says).collect();
        assert_eq!(says, ["What", "Why"]);
    }

    #[test]
    fn a_text_that_hides_what_comes_after_it_is_known() {
        for closed in [
            "Plain",
            "- a list\n  - in a list",
            "> quoted",
            "```\ncode\n```",
            "<!-- hint -->",
            "<details>\n\nmore\n\n</details>",
            "| a | b |",
        ] {
            assert!(!swallows_what_follows(closed), "{closed}");
        }
        for open in [
            "<!-- hint",
            "```\ncode",
            "~~~~\ncode\n~~~",
            "<details>\n\nmore",
            "<pre>\nmore",
            "</details><details><summary>more</summary>",
        ] {
            assert!(swallows_what_follows(open), "{open}");
        }
    }
}
