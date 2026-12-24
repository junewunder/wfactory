use std::path::{Path, PathBuf};

pub const ALLOWED: [&str; 5] = [
    "AGENTS.md",
    "CLAUDE.md",
    "README.md",
    "docs/harness.md",
    "docs/overseer.md",
];
pub const DELETED_DECISIONS: &str = "docs/decisions.md";
pub const AGENTS_MAX_WORDS: usize = 250;
pub const OVERSEER_MAX_WORDS: usize = 1600;

fn words(text: &str) -> usize {
    text.split_whitespace().count()
}

pub fn agents_over_limit(agents: &str) -> Option<String> {
    let count = words(agents);
    (count > AGENTS_MAX_WORDS).then(|| {
        format!(
            "AGENTS.md is {count} words, over the {AGENTS_MAX_WORDS} it may hold: it is read on every turn. Turn a rule into a check to make room."
        )
    })
}

pub fn overseer_over_limit(guide: &str) -> Option<String> {
    let count = words(guide);
    (count > OVERSEER_MAX_WORDS).then(|| {
        format!(
            "docs/overseer.md is {count} words, over the {OVERSEER_MAX_WORDS} it may hold: it gives the overseer a goal and what looking cannot tell, and an answer to each incident boxes it in. Say what to do about a fault in the fault's own message, or cut a line the overseer would work out by itself."
        )
    })
}

pub fn message(path: &Path) -> String {
    if path == Path::new(DELETED_DECISIONS) {
        return format!(
            "{DELETED_DECISIONS} was deleted and stays deleted: put the reason for a change in its commit message and delete the file. An issue or a review that asks for an entry there is met by the commit message."
        );
    }
    format!(
        "{}: docs hold only what has no other source. Put the reason for a change in its commit message and what an agent starting a harness needs in docs/harness.md; let code, --help, a diagram or the log say the rest.",
        path.display()
    )
}

pub fn disallowed(root: &Path, markdown_files: &[PathBuf]) -> Vec<PathBuf> {
    markdown_files
        .iter()
        .map(|path| path.strip_prefix(root).unwrap_or(path).to_path_buf())
        .filter(|relative| !is_allowed(relative))
        .collect()
}

fn is_allowed(relative: &Path) -> bool {
    ALLOWED.iter().any(|allowed| relative == Path::new(allowed))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        AGENTS_MAX_WORDS, DELETED_DECISIONS, OVERSEER_MAX_WORDS, agents_over_limit, disallowed,
        overseer_over_limit,
    };

    fn words(count: usize) -> String {
        vec!["word"; count].join(" ")
    }

    #[test]
    fn agents_md_may_hold_250_words_and_no_more() {
        assert_eq!(agents_over_limit(&words(AGENTS_MAX_WORDS)), None);
        assert_eq!(
            agents_over_limit(&words(AGENTS_MAX_WORDS + 1)).as_deref(),
            Some(
                "AGENTS.md is 251 words, over the 250 it may hold: it is read on every turn. Turn a rule into a check to make room."
            )
        );
    }

    #[test]
    fn the_overseers_guide_may_hold_1600_words_and_past_them_says_where_an_answer_belongs() {
        assert_eq!(overseer_over_limit(&words(OVERSEER_MAX_WORDS)), None);
        let refused = overseer_over_limit(&words(OVERSEER_MAX_WORDS + 1));
        assert!(
            refused.as_deref().is_some_and(|refused| refused
                .starts_with("docs/overseer.md is 1601 words, over the 1600 it may hold")
                && refused.contains("in the fault's own message")),
            "Refuse the word past the limit and name where it belongs, but got {refused:?}"
        );
    }

    #[test]
    fn only_the_five_docs_pass() {
        let root = Path::new("/w");
        let files: Vec<PathBuf> = [
            "/w/AGENTS.md",
            "/w/CLAUDE.md",
            "/w/docs/decisions.md",
            "/w/docs/harness.md",
            "/w/docs/overseer.md",
            "/w/README.md",
            "/w/crates/wf/AGENTS.md",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(
            disallowed(root, &files),
            [DELETED_DECISIONS, "crates/wf/AGENTS.md"].map(PathBuf::from)
        );
    }
}
