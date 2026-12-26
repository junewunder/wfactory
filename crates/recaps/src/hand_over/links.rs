use std::path::Path;

use wf::Hand;

use crate::make::Text;
use crate::pointed::{PointsAt, what_a_link_points_at};

use super::words::{Piece, few};

const SCHEMES_OF_APPS: [&str; 10] = [
    "t3", "claude", "codex", "cursor", "vscode", "windsurf", "opencode", "gemini", "zed", "copilot",
];
const PAGES_OF_APPS: [&str; 6] = [
    "claude.ai/",
    "chatgpt.com/",
    "chat.openai.com/",
    "cursor.com/agents",
    "gemini.google.com/",
    "github.com/copilot",
];
const SCHEME_ENDS: &str = "://";
const NAMES_A_FILE: &str = "://file/";
const ENDS_A_LINK: [char; 8] = [')', '>', ']', '"', '\'', '`', '<', ','];
const CLOSES_AROUND_A_LINK: [char; 6] = [')', '>', ']', '"', '\'', '`'];
const ENDS_A_SENTENCE: [char; 5] = ['.', ':', ';', '!', '?'];
const WORDS_OF_WHAT_WAS_ASKED: usize = 16;

fn opens_in_an_app(link: &str) -> bool {
    let Some((scheme, rest)) = link.split_once(SCHEME_ENDS) else {
        return false;
    };
    if matches!(scheme, "http" | "https") {
        let page = rest.strip_prefix("www.").unwrap_or(rest);
        return PAGES_OF_APPS.iter().any(|app| page.starts_with(app));
    }
    SCHEMES_OF_APPS.iter().any(|app| scheme.starts_with(app))
}

fn next_link(text: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(found) = text[from..].find(SCHEME_ENDS) {
        let ends = from + found;
        let in_a_scheme = |letter: char| letter.is_ascii_alphanumeric() || "+-.".contains(letter);
        let starts = text[..ends]
            .char_indices()
            .rev()
            .take_while(|(_, letter)| in_a_scheme(*letter))
            .last()
            .map_or(ends, |(at, _)| at);
        let after = text[ends..]
            .find(|letter: char| letter.is_whitespace() || ENDS_A_LINK.contains(&letter))
            .map_or(text.len(), |length| ends + length);
        let link = text[starts..after].trim_end_matches(ENDS_A_SENTENCE);
        if opens_in_an_app(link) {
            return Some((starts, starts + link.len()));
        }
        from = ends + SCHEME_ENDS.len();
    }
    None
}

fn add_words(told: &mut Vec<Piece>, open: &mut Piece, text: &str) {
    for letter in text.chars() {
        if !letter.is_whitespace() {
            open.text.push(letter);
        } else if !open.text.is_empty() {
            told.push(std::mem::replace(open, Piece::word("")));
        }
    }
}

pub fn with_links_explained(text: &str, points_at: impl Fn(&str) -> String) -> Vec<Piece> {
    let mut told = Vec::new();
    let mut open = Piece::word("");
    let mut rest = text;
    while let Some((starts, ends)) = next_link(rest) {
        let closed = rest[ends..]
            .find(|letter: char| !CLOSES_AROUND_A_LINK.contains(&letter))
            .map_or(rest.len(), |length| ends + length);
        add_words(&mut told, &mut open, &rest[..closed]);
        open.text
            .push_str(&format!(" [{}]", points_at(&rest[starts..ends])));
        open.explains_a_link = true;
        rest = &rest[closed..];
    }
    add_words(&mut told, &mut open, rest);
    told.extend(Some(open).filter(|open| !open.text.is_empty()));
    told
}

pub fn in_words(
    link: &str,
    this_session: &str,
    folder: &Path,
    text: &Text,
    hand: &Hand<'_, ()>,
) -> String {
    if let Some((_, file)) = link.split_once(NAMES_A_FILE) {
        return format!("the file /{}", file.trim_start_matches('/'));
    }
    let found = what_a_link_points_at(link, this_session, folder, hand).unwrap_or_else(|error| {
        tracing::warn!(name: "recap.link_unread", error = format!("{error:#}"), "recap.link_unread");
        None
    });
    match found {
        None => String::from(
            "a link that only its app opens; what it points at is not known on this machine",
        ),
        Some(PointsAt::ThisSession) => String::from("the chat of the session handed over here"),
        Some(PointsAt::NotShown { session, why }) => format!("the session {session}. {why}"),
        Some(PointsAt::Session { session, asked }) => {
            let asked = asked.map_or_else(
                || String::from("what it was asked is not known"),
                |asked| {
                    let asked = few(&text.on_one_line(&asked), WORDS_OF_WHAT_WAS_ASKED);
                    format!("which was first asked: {asked:?}")
                },
            );
            format!("the session {session}, {asked}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::with_links_explained;

    #[test]
    fn only_a_link_of_an_app_is_followed_by_what_it_points_at() {
        for (text, told) in [
            ("as in t3-thread://h/1.", "as in t3-thread://h/1 [X]."),
            (
                "[fold](t3-thread://h/1) it",
                "[fold](t3-thread://h/1) [X] it",
            ),
            (
                "https://claude.ai/chat/1 and https://example.com/a",
                "https://claude.ai/chat/1 [X] and https://example.com/a",
            ),
            ("é cursor://file/a/b", "é cursor://file/a/b [X]"),
            ("postgres://localhost/db", "postgres://localhost/db"),
            ("://", "://"),
        ] {
            let pieces = with_links_explained(text, |_| String::from("X"));
            let said: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();
            assert_eq!(said.join(" "), told);
            for piece in &pieces {
                assert_eq!(piece.explains_a_link, piece.text.contains(" [X]"), "{told}");
            }
        }
    }
}
