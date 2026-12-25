use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::{files, sentence_lines};

pub const ALLOWED: &[&str] = &[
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
        "{}: docs hold only what has no other source. Put the reason for a change in its commit message and what an agent starting a harness needs in docs/harness.md, and what a session needs when it edits certain files in a guide, guides/NAME.md; let code, --help, a diagram or the log say the rest.",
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

pub fn is_guide(relative: &Path) -> bool {
    relative
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|folder| folder == "guides")
}

fn is_allowed(relative: &Path) -> bool {
    is_guide(relative) || ALLOWED.iter().any(|allowed| relative == Path::new(allowed))
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "md")?;
    let disallowed = disallowed(root, &files);
    if !disallowed.is_empty() {
        let refused: Vec<String> = disallowed.iter().map(|path| message(path)).collect();
        bail!("{}", refused.join("\n"))
    }
    let read = |relative: &str| {
        std::fs::read_to_string(root.join(relative))
            .with_context(|| format!("cannot read {relative}"))
    };
    let mut faults: Vec<String> = agents_over_limit(&read("AGENTS.md")?)
        .into_iter()
        .chain(overseer_over_limit(&read("docs/overseer.md")?))
        .collect();
    for guide in sentence_lines::ONE_SENTENCE_A_LINE {
        faults.extend(sentence_lines::sharing_a_line(guide, &read(guide)?));
    }
    if faults.is_empty() {
        return Ok(());
    }
    bail!("{}", faults.join("\n"))
}

#[cfg(test)]
mod tests {
    use crate::sentence_lines;
    use std::path::{Path, PathBuf};

    use super::{
        AGENTS_MAX_WORDS, DELETED_DECISIONS, OVERSEER_MAX_WORDS, agents_over_limit, check,
        disallowed, overseer_over_limit,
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
    fn only_the_five_docs_and_guides_pass() {
        let root = Path::new("/w");
        let files: Vec<PathBuf> = [
            "/w/AGENTS.md",
            "/w/CLAUDE.md",
            "/w/docs/decisions.md",
            "/w/docs/harness.md",
            "/w/docs/overseer.md",
            "/w/README.md",
            "/w/crates/wf/AGENTS.md",
            "/w/guides/greet.md",
            "/w/crates/wf/guides/greet.md",
            "/w/crates/guides/src/greet.md",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(
            disallowed(root, &files),
            [
                DELETED_DECISIONS,
                "crates/wf/AGENTS.md",
                "crates/guides/src/greet.md",
            ]
            .map(PathBuf::from)
        );
    }

    fn with_docs(text: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        crate::files::tests::git(root.path(), &["init", "--quiet"]).unwrap();
        std::fs::create_dir(root.path().join("docs")).unwrap();
        for path in ["AGENTS.md", "docs/harness.md", "docs/overseer.md"] {
            std::fs::write(root.path().join(path), text).unwrap();
        }
        root
    }

    #[test]
    fn the_docs_step_refuses_a_second_sentence_on_a_line_of_a_guide_and_a_long_overseers_guide() {
        let shared = "- One stands. Two stands.\n";
        let root = with_docs(shared);
        let refused = check(root.path()).unwrap_err().to_string();
        assert_eq!(refused.lines().count(), 2, "{refused}");
        for guide in sentence_lines::ONE_SENTENCE_A_LINE {
            assert!(refused.contains(&format!("{guide}:1: ")), "{refused}");
            std::fs::write(
                root.path().join(guide),
                shared.replace("stands. ", "stands.\n  "),
            )
            .unwrap();
        }
        check(root.path()).unwrap();
        let too_long = "word ".repeat(OVERSEER_MAX_WORDS + 1);
        std::fs::write(root.path().join("docs/overseer.md"), too_long).unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        assert!(
            refused.contains("docs/overseer.md is 1601 words"),
            "{refused}"
        );
    }

    #[test]
    fn the_docs_step_refuses_the_decisions_file_when_it_comes_back() {
        let root = with_docs("One stands.\n");
        check(root.path()).unwrap();
        std::fs::write(root.path().join(DELETED_DECISIONS), "# Why\n").unwrap();
        for tracked in [false, true] {
            if tracked {
                crate::files::tests::git(root.path(), &["add", DELETED_DECISIONS]).unwrap();
            }
            let refused = check(root.path()).unwrap_err().to_string();
            for part in [
                DELETED_DECISIONS,
                "put the reason for a change in its commit message",
            ] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }
}
