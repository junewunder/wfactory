use std::collections::BTreeSet;

use crate::left::Note;

const SAY_LITTLE: [&str; 24] = [
    "a", "an", "and", "as", "at", "be", "by", "for", "from", "in", "into", "is", "it", "its", "no",
    "not", "of", "on", "or", "that", "the", "to", "when", "with",
];
const SHORTEST_PLURAL: usize = 4;

fn telling_words(title: &str) -> BTreeSet<String> {
    title
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty() && !SAY_LITTLE.contains(word))
        .map(|word| match word.strip_suffix('s') {
            Some(one) if word.len() >= SHORTEST_PLURAL && !one.ends_with('s') => one.to_owned(),
            _ => word.to_owned(),
        })
        .collect()
}

pub fn are_close(one: &str, other: &str) -> bool {
    let (one, other) = (telling_words(one), telling_words(other));
    let shared = one.intersection(&other).count();
    shared > 0 && 8 * shared > 3 * (one.len() + other.len())
}

fn file_in(place: &str) -> String {
    let first = place.split([' ', ',', '#']).next().unwrap_or_default();
    let named = match first.contains(['.', '/']) {
        true => first,
        false => place,
    };
    let starts_what_is_in_it = |at: usize| {
        named[..at].contains(['.', '/'])
            || named[at + 1..].starts_with(|c: char| c.is_ascii_digit())
    };
    let file = named
        .match_indices(':')
        .find(|(at, _)| starts_what_is_in_it(*at))
        .map_or(named, |(at, _)| &named[..at]);
    file.trim_start_matches("./").to_lowercase()
}

impl Note {
    pub fn may_double(&self, other: &Note) -> bool {
        let is_the_same_place =
            !self.place.is_empty() && file_in(&self.place) == file_in(&other.place);
        is_the_same_place || are_close(&self.title, &other.title)
    }
}

#[cfg(test)]
mod tests {
    use super::{are_close, file_in};

    #[test]
    fn a_title_in_nearly_the_same_words_is_close_and_one_about_something_else_is_not() {
        for (one, other) in [
            ("Retry the upload", "retry uploads"),
            (
                "Retry the upload when the network drops",
                "Retry an upload when network drops out",
            ),
        ] {
            assert!(are_close(one, other), "{one} / {other}");
        }
        for (one, other) in [
            ("Test the parser", "Test the lexer"),
            ("Support Python 3.12", "Support Python 3.13"),
            ("Retry the upload", "Retry the download of a report"),
            ("The", "The"),
        ] {
            assert!(!are_close(one, other), "{one} / {other}");
        }
    }

    #[test]
    fn a_place_is_the_same_wherever_in_the_file_it_points() {
        for place in [
            "src/send.rs",
            "./src/send.rs:40",
            "src/send.rs:40-52",
            "src/send.rs#L40",
            "src/send.rs:L40",
            "src/send.rs:retry",
            "src/send.rs::retry",
            "./src/send.rs::Sender::retry",
            "src/send.rs, in retry",
        ] {
            assert_eq!(file_in(place), "src/send.rs");
        }
        assert_eq!(file_in("Makefile:40"), "makefile");
        assert_eq!(file_in("lane::Issues::close"), "lane::issues::close");
        assert_eq!(file_in("The upload page"), "the upload page");
    }
}
