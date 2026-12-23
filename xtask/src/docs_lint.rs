pub mod wrong_if;

use std::path::{Path, PathBuf};

pub const ALLOWED: [&str; 6] = [
    "AGENTS.md",
    "CLAUDE.md",
    "README.md",
    "docs/decisions.md",
    "docs/harness.md",
    "docs/overseer.md",
];
pub const AGENTS_MAX_WORDS: usize = 250;
pub const DECISION_MAX_WORDS: usize = 120;

const _: () = assert!(
    experiments::FINDING_MAX_WORDS <= DECISION_MAX_WORDS,
    "a finding may be no longer than a decision entry: lower experiments::FINDING_MAX_WORDS"
);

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

struct Entry<'doc> {
    heading: &'doc str,
    is_h2: bool,
    body: Vec<&'doc str>,
}

impl Entry<'_> {
    fn words(&self) -> usize {
        self.body.iter().map(|line| words(line)).sum()
    }

    fn is_a_topic(&self) -> bool {
        self.is_h2 && self.words() == 0
    }
}

fn entries(decisions: &str) -> Vec<Entry<'_>> {
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for line in decisions.lines() {
        let h2 = line.strip_prefix("## ");
        if let Some(heading) = h2.or_else(|| line.strip_prefix("### ")) {
            entries.push(Entry {
                heading: heading.trim(),
                is_h2: h2.is_some(),
                body: Vec::new(),
            });
        } else if let Some(entry) = entries.last_mut() {
            entry.body.push(line);
        }
    }
    entries
}

pub fn decisions_over_limit(decisions: &str) -> Vec<String> {
    entries(decisions)
        .iter()
        .filter_map(|entry| {
            let count = entry.words();
            (count > DECISION_MAX_WORDS).then(|| {
                format!(
                    "docs/decisions.md: \"{}\" is {count} words, over the {DECISION_MAX_WORDS} an entry may hold: keep the reason, cut the rest.",
                    entry.heading
                )
            })
        })
        .collect()
}

pub fn message(path: &Path) -> String {
    format!(
        "{}: docs hold only what has no other source. Put the reason for a change in its commit message, a bet on something outside the code in docs/decisions.md with its \"Wrong if: \" line, and what an agent starting a harness needs in docs/harness.md; let code, --help, a diagram or the log say the rest.",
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
        AGENTS_MAX_WORDS, DECISION_MAX_WORDS, agents_over_limit, decisions_over_limit, disallowed,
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
    fn a_decision_may_hold_120_words_not_counting_its_heading() {
        let doc = format!(
            "# Decisions\n\n{}\n\n## Fits exactly\n\n{}\n\n## One too many\n\n{}\n{}\n",
            words(500),
            words(DECISION_MAX_WORDS),
            words(DECISION_MAX_WORDS),
            "word"
        );
        assert_eq!(
            decisions_over_limit(&doc),
            vec![String::from(
                "docs/decisions.md: \"One too many\" is 121 words, over the 120 an entry may hold: keep the reason, cut the rest."
            )]
        );
    }

    #[test]
    fn each_decision_in_a_topic_has_its_own_word_limit() {
        let body = words(DECISION_MAX_WORDS);
        let doc = format!(
            "## Jobs\n\n### Fits\n{body}\n### Too long\n{body} extra\n## Cache\n### Fits again\n{body}"
        );
        let violations = decisions_over_limit(&doc);
        assert_eq!(violations.len(), 1);
        assert!(
            violations[0].contains("Too long"),
            "Report the individual decision that needs cutting"
        );
    }

    #[test]
    fn only_the_six_docs_pass() {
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
            vec![PathBuf::from("crates/wf/AGENTS.md")]
        );
    }
}
