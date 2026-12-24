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

    use super::{AGENTS_MAX_WORDS, DELETED_DECISIONS, agents_over_limit, disallowed};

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
