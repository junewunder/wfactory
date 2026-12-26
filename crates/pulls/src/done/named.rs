use lane::Repository;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

const CLOSING: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];

fn written(body: &str) -> String {
    let mut text = String::new();
    let mut apart = 0usize;
    let mut ended = 0;
    for (event, at) in Parser::new(body).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::BlockQuote(_) | Tag::HtmlBlock) => apart += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::BlockQuote(_) | TagEnd::HtmlBlock) => {
                apart = apart.saturating_sub(1);
            }
            Event::Text(words) if apart == 0 => {
                if at.start != ended {
                    text.push('\n');
                }
                text.push_str(&words);
                ended = at.end;
            }
            _ => {}
        }
    }
    text.to_ascii_lowercase()
}

fn follows_a_closing_word(before: &str) -> bool {
    let words = before.trim_end_matches([' ', '\t']);
    if words.len() == before.len() {
        return false;
    }
    let words = words.strip_suffix(':').unwrap_or(words);
    let rest = words.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_'));
    CLOSING.contains(&&words[rest.len()..])
}

pub fn closed_by(body: &str, url: &str) -> Vec<u64> {
    let url = url.to_ascii_lowercase();
    let Some((repository, _)) = url.rsplit_once("/pull/") else {
        return Vec::new();
    };
    let of = format!("{repository}/issues/0");
    let Some(here) = Repository::of_issue(&of) else {
        return Vec::new();
    };
    let own = format!("{}/issues/", lane::without_scheme(repository));
    let text = written(body);
    here.references(&text)
        .into_iter()
        .filter(|reference| follows_a_closing_word(&text[..reference.start]))
        .filter_map(|reference| reference.issue?.strip_prefix(&own)?.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::closed_by;

    fn closed(body: &str) -> Vec<u64> {
        closed_by(body, "https://github.com/O/r/pull/7")
    }

    #[test]
    fn a_closing_word_right_before_an_issue_names_it() {
        for body in [
            "Closes #5",
            "closes: #5",
            "It is dark.\n\nThis FIXES #5.",
            "- resolved o/R#5",
            "Fix https://github.com/o/r/issues/5",
            "Closed GH-5",
        ] {
            assert_eq!(closed(body), [5], "{body}");
        }
        assert_eq!(closed("Fixes #5, closes #6"), [5, 6]);
    }

    #[test]
    fn an_issue_only_mentioned_is_not_closed() {
        for body in [
            "Part of #5",
            "See #5, which closes the case",
            "Closes the gap #5 left",
            "hotfixes #5",
            "bug-fixes #5",
            "closes other/repo#5",
            "`closes #5`",
            "```\ncloses #5\n```",
            "> closes #5",
            "<!-- closes #5 -->",
            "Told in a <!-- closes #5 --> comment",
        ] {
            assert_eq!(closed(body), [0u64; 0], "{body}");
        }
    }
}
