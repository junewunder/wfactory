use super::markdown::{phrase_starts, with_code_masked};

pub struct Phrases {
    pub acceptance_titles: &'static [&'static str],
    pub prerequisite: &'static [&'static str],
    pub history: &'static [&'static str],
    pub tracking: &'static [&'static str],
    pub reserved_for_the_owner: &'static [&'static str],
    pub declares: &'static [&'static str],
    pub before_declares: &'static [&'static str],
    pub observed_titles: &'static [&'static str],
    pub reproduce_titles: &'static [&'static str],
    pub expected_titles: &'static [&'static str],
    pub cause_titles: &'static [&'static str],
    pub may_state_a_cause: &'static [&'static str],
}

pub const PHRASES: Phrases = Phrases {
    acceptance_titles: &[
        "done when",
        "acceptance",
        "acceptance criteria",
        "definition of done",
    ],
    prerequisite: &["Blocked by", "Depends on"],
    history: &["added in", "fixed in", "introduced in", "landed in"],
    tracking: &["tracking only"],
    reserved_for_the_owner: &[
        "owner's call",
        "owner's choice",
        "owner's decision",
        "owner's to decide",
        "owner decides",
        "owner must decide",
        "owner has to decide",
        "owner to decide",
        "up to the owner",
        "needs the owner",
        "needs the owner's answer",
        "needs the owner's approval",
    ],
    declares: &[
        "fn",
        "struct",
        "enum",
        "trait",
        "impl",
        "mod",
        "type",
        "const",
        "static",
        "union",
        "macro_rules!",
        "def",
        "class",
        "function",
        "func",
        "interface",
    ],
    before_declares: &[
        "pub", "async", "unsafe", "const", "static", "extern", "export", "default", "abstract",
        "public", "private",
    ],
    observed_titles: &[
        "observed",
        "observed behavior",
        "observed behaviour",
        "actual",
        "actual behavior",
        "actual behaviour",
        "actual result",
        "actual results",
        "what happened",
    ],
    reproduce_titles: &[
        "to reproduce",
        "how to reproduce",
        "steps to reproduce",
        "reproduce",
        "reproduction",
    ],
    expected_titles: &[
        "expected",
        "expected behavior",
        "expected behaviour",
        "expected result",
        "expected results",
        "what was expected",
    ],
    cause_titles: &[
        "suspected cause (not verified)",
        "suspected cause",
        "possible cause",
        "likely cause",
        "root cause",
        "cause",
        "diagnosis",
    ],
    may_state_a_cause: &[
        "because",
        "due to",
        "caused by",
        "cause is",
        "cause was",
        "the cause",
        "root cause",
    ],
};

pub fn says_any(text: &str, phrases: &[&str]) -> bool {
    let lowercase = with_code_masked(text)
        .replace('’', "'")
        .replace('*', "")
        .to_ascii_lowercase();
    let words = lowercase
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ");
    phrases.iter().any(|phrase| {
        phrase_starts(&words, phrase)
            .into_iter()
            .any(|at| !words[at + phrase.len()..].starts_with("'s"))
    })
}
