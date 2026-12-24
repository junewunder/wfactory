use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

pub const ONE_SENTENCE_A_LINE: [&str; 3] =
    ["docs/decisions.md", "docs/harness.md", "docs/overseer.md"];

const NEVER_END_A_SENTENCE: [&str; 5] = ["e.g", "i.e", "cf", "vs", "approx"];
const END_ONE_ONLY_BEFORE_A_NEW_START: [&str; 4] = ["etc", "al", "a.m", "p.m"];
const LOWER_CASE_NAMES: [&str; 2] = ["wf", "wfactory"];

const INLINE_CODE: char = '\u{FFFC}';
const SPACE_IN_A_LINK: char = '\u{A0}';
const SHOWN_WORDS: usize = 6;

#[derive(Debug, Clone, Copy)]
struct Placed {
    letter: char,
    at: usize,
}

pub fn sharing_a_line(path: &str, doc: &str) -> Vec<String> {
    second_sentences(doc)
        .into_iter()
        .map(|at| {
            let line = doc[..at].matches('\n').count() + 1;
            let opening: Vec<&str> = doc[at..]
                .lines()
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .take(SHOWN_WORDS)
                .collect();
            format!(
                "{path}:{line}: a second sentence begins at \"{}\": start a new line there, indented as far as the text of its list item, so that git can merge a change to one sentence with a change to another",
                opening.join(" ")
            )
        })
        .collect()
}

fn second_sentences(doc: &str) -> Vec<usize> {
    paragraphs(doc)
        .iter()
        .flat_map(|paragraph| {
            (0..paragraph.len()).filter_map(|end| next_on_the_line(paragraph, end))
        })
        .collect()
}

fn paragraphs(doc: &str) -> Vec<Vec<Placed>> {
    let mut found = vec![Vec::new()];
    let mut links = 0usize;
    let mut events = Parser::new_ext(doc, Options::ENABLE_TABLES).into_offset_iter();
    while let Some((event, range)) = events.next() {
        let mut push = |letter, at| {
            if let Some(paragraph) = found.last_mut() {
                paragraph.push(Placed { letter, at });
            }
        };
        match event {
            Event::Text(text) => {
                for (offset, letter) in text.char_indices() {
                    let letter = if links > 0 && letter.is_whitespace() {
                        SPACE_IN_A_LINK
                    } else {
                        letter
                    };
                    push(letter, range.start + offset);
                }
            }
            Event::Code(_) => push(INLINE_CODE, range.start),
            Event::SoftBreak | Event::HardBreak => push('\n', range.start),
            Event::Start(Tag::Link { .. } | Tag::Image { .. }) => links += 1,
            Event::End(TagEnd::Link | TagEnd::Image) => links -= 1,
            Event::Start(Tag::Emphasis | Tag::Strong)
            | Event::End(TagEnd::Emphasis | TagEnd::Strong) => {}
            Event::Start(
                skipped
                @ (Tag::Table(_) | Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Heading { .. }),
            ) => {
                let end = skipped.to_end();
                events.by_ref().find(|(event, _)| *event == Event::End(end));
                found.push(Vec::new());
            }
            Event::Start(_) | Event::End(_) | Event::Rule => found.push(Vec::new()),
            _ => {}
        }
    }
    found
}

fn next_on_the_line(paragraph: &[Placed], end: usize) -> Option<usize> {
    if !matches!(paragraph[end].letter, '.' | '?' | '!') {
        return None;
    }
    let after = &paragraph[end + 1..];
    let closers = after
        .iter()
        .take_while(|placed| matches!(placed.letter, ')' | ']' | '"' | '\'' | '”' | '’'))
        .count();
    let spaces = after[closers..]
        .iter()
        .take_while(|placed| placed.letter == ' ')
        .count();
    let next = &after[closers + spaces..];
    next.first().filter(|first| first.letter != '\n')?;
    let space = after[closers..][..spaces].last()?;
    let word = word_before(&paragraph[..end]);
    let needs_a_new_start = closers > 0
        || word.ends_with('.')
        || END_ONE_ONLY_BEFORE_A_NEW_START.contains(&word.as_str());
    let ends =
        !NEVER_END_A_SENTENCE.contains(&word.as_str()) && (!needs_a_new_start || starts_anew(next));
    ends.then_some(space.at + 1)
}

fn word_before(text: &[Placed]) -> String {
    let start = text
        .iter()
        .rposition(|placed| placed.letter.is_whitespace())
        .map_or(0, |space| space + 1);
    letters(&text[start..])
        .trim_start_matches(|letter: char| !letter.is_alphanumeric())
        .to_lowercase()
}

fn starts_anew(next: &[Placed]) -> bool {
    let word: Vec<Placed> = next
        .iter()
        .copied()
        .take_while(|placed| placed.letter.is_alphanumeric())
        .collect();
    !next
        .first()
        .is_some_and(|first| first.letter.is_lowercase())
        || LOWER_CASE_NAMES.contains(&letters(&word).as_str())
}

fn letters(text: &[Placed]) -> String {
    text.iter().map(|placed| placed.letter).collect()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::{second_sentences, sharing_a_line};

    fn begin_at(doc: &str) -> Vec<&str> {
        second_sentences(doc)
            .into_iter()
            .map(|at| doc[at..].split_whitespace().next().unwrap())
            .collect()
    }

    #[test]
    fn a_second_sentence_on_a_line_is_refused_with_where_to_break_it() {
        assert_eq!(
            sharing_a_line(
                "docs/harness.md",
                "# Title\n\n- One stands.\n  Two stands. Three begins the same line as two does.\n"
            ),
            [
                "docs/harness.md:4: a second sentence begins at \"Three begins the same line as\": start a new line there, indented as far as the text of its list item, so that git can merge a change to one sentence with a change to another"
            ]
        );
    }

    #[test]
    fn every_way_a_sentence_ends_is_seen() {
        for (doc, next) in [
            ("It ends. wf goes on.", "wf"),
            ("It ends. `up` goes on.", "`up`"),
            ("It ends in `up`. Then more.", "Then"),
            ("**It ends.** Then more.", "Then"),
            ("**It ends.** wf goes on.", "wf"),
            ("Does it end? Yes.", "Yes."),
            ("It ends (here.) Then more.", "Then"),
            ("It said \"stop.\" wf goes on.", "wf"),
            ("It ends in [a guide.](g.md) Then more.", "Then"),
            ("Files, logs, etc. Then more.", "Then"),
            ("That is never a no. This is.", "This"),
            ("It ends. **Then** more.", "**Then**"),
            ("It ends. [Then](g.md) more.", "[Then](g.md)"),
            ("1. It ends. Then more.", "Then"),
            ("- Outer.\n  - It ends. Then more.", "Then"),
            ("> It ends. Then more.", "Then"),
        ] {
            assert_eq!(begin_at(doc), [next], "{doc}");
        }
    }

    #[test]
    fn what_only_looks_like_a_sentence_end_is_left_alone() {
        for doc in [
            "One sentence.\nAnother on its own line.",
            "Use a worker, e.g. Claude, i.e. The one named, cf. Codex vs. Claude.",
            "Files, logs, etc. are kept (tests, docs, etc.) as they are.",
            "It waits... and goes on.",
            "The \"why?\" of a choice, and the \"stop!\" of a run.",
            "Version 1.2 of docs/harness.md is at example.com/a.b?c=d now.",
            "Run `a. B? C! D` and ``x. `Y` ``.",
            "Read [One. Two](guide.md \"Three. Four\") and ![Five. Six](a.png).",
            "| One. Two | Three. Four |\n|---|---|\n| Five. Six | Seven. Eight |",
            "```text\nOne. Two.\n```",
            "    One. Two.",
            "<div>\nOne. Two.\n</div>",
            "## One. Two",
            "1. One.\n2. Two.",
            "- One.\n- Two.\n\nThree.",
        ] {
            assert_eq!(begin_at(doc), Vec::<&str>::new(), "{doc}");
        }
    }

    fn merged(ours: &str, base: &str, theirs: &str) -> (bool, String) {
        let folder = tempfile::tempdir().unwrap();
        for (name, text) in [("ours", ours), ("base", base), ("theirs", theirs)] {
            std::fs::write(folder.path().join(name), text).unwrap();
        }
        let output = Command::new("git")
            .args(["merge-file", "--stdout", "ours", "base", "theirs"])
            .current_dir(folder.path())
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
        )
    }

    #[test]
    fn two_changes_to_different_sentences_of_one_item_merge_only_in_the_layout_the_lint_asks_for() {
        let asked_for = "- A lane takes a unit.\n  It runs the program.\n  It lands the work.\n";
        let refused = asked_for.replace("\n  ", " ");
        let first = |item: &str| item.replace("takes a unit", "claims a unit");
        let last = |item: &str| item.replace("lands the work", "hands off the work");

        assert_eq!(begin_at(&refused).len(), 2);
        assert!(!merged(&first(&refused), &refused, &last(&refused)).0);

        assert!(begin_at(asked_for).is_empty());
        assert_eq!(
            merged(&first(asked_for), asked_for, &last(asked_for)),
            (true, first(&last(asked_for)))
        );
    }
}
