use std::collections::BTreeSet;

use secrets::Secrets;

pub fn holds_words_of_a_session(
    why: &str,
    of_sessions: &BTreeSet<String>,
    secrets: &Secrets,
) -> Option<String> {
    if secrets.hide(why) != why {
        return Some(String::from("a known password or token"));
    }
    if let Some(path) = why
        .split_whitespace()
        .map(bare)
        .find(|word| is_a_path(word))
    {
        return Some(format!("the path {path}"));
    }
    of_sessions
        .iter()
        .find(|phrase| says(why, phrase))
        .map(|phrase| format!("{phrase:?}, which a session ran or read"))
}

fn bare(word: &str) -> &str {
    word.trim_matches(|letter: char| {
        !letter.is_alphanumeric() && !matches!(letter, '/' | '~' | '.' | '$')
    })
    .trim_end_matches('.')
}

fn is_a_path(word: &str) -> bool {
    let has_a_root = ["/", "~/", "./", "../", "$"]
        .iter()
        .any(|root| word.starts_with(root));
    let parts = word.split('/').count();
    word.contains('/') && !word.contains("://") && (has_a_root || parts > 2 || word.contains('.'))
}

fn says(why: &str, phrase: &str) -> bool {
    let is_part_of_a_word =
        |letter: Option<char>| letter.is_some_and(|it| it.is_alphanumeric() || it == '_');
    let (why, phrase) = (why.to_lowercase(), phrase.to_lowercase());
    why.match_indices(&phrase).any(|(at, found)| {
        !is_part_of_a_word(why[..at].chars().next_back())
            && !is_part_of_a_word(why[at + found.len()..].chars().next())
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use secrets::Secrets;

    use super::holds_words_of_a_session;

    fn refused(why: &str) -> bool {
        let of_sessions = BTreeSet::from(["quillonctl", "git push", "ledger.md"].map(String::from));
        holds_words_of_a_session(why, &of_sessions, &Secrets::default()).is_some()
    }

    #[test]
    fn a_reason_with_a_path_or_a_command_of_a_session_is_refused_and_plain_words_are_not() {
        for why in [
            "Quillonctl is ours",
            "we use git push here",
            "see (/home/quillon/notes).",
            "it lives in src/a.rs",
            "it lives in crates/one/src",
            "~/notes says so",
            "ledger.md is short",
        ] {
            assert!(refused(why), "{why}");
        }
        for why in [
            "Both and/or either is fine.",
            "People push by hand on purpose",
            "the quillonctls are gone",
            "It costs less than a fix would.",
        ] {
            assert!(!refused(why), "{why}");
        }
    }
}
