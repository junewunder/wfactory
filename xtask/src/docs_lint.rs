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
pub const OVERSEER_MAX_WORDS: usize = 1600;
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

pub fn overseer_over_limit(guide: &str) -> Option<String> {
    let count = words(guide);
    (count > OVERSEER_MAX_WORDS).then(|| {
        format!(
            "docs/overseer.md is {count} words, over the {OVERSEER_MAX_WORDS} it may hold: it gives the overseer a goal and what looking cannot tell, and an answer to each incident boxes it in. Say what to do about a fault in the fault's own message, or cut a line the overseer would work out by itself."
        )
    })
}

pub fn decisions_over_limit(decisions: &str) -> Vec<String> {
    let mut entries: Vec<(&str, Vec<&str>)> = Vec::new();
    for line in decisions.lines() {
        if let Some(heading) = line
            .strip_prefix("## ")
            .or_else(|| line.strip_prefix("### "))
        {
            entries.push((heading.trim(), Vec::new()));
        } else if let Some((_, body)) = entries.last_mut() {
            body.push(line);
        }
    }
    entries
        .into_iter()
        .filter_map(|(heading, body)| {
            let count = body.iter().map(|line| words(line)).sum::<usize>();
            (count > DECISION_MAX_WORDS).then(|| {
                format!(
                    "docs/decisions.md: \"{heading}\" is {count} words, over the {DECISION_MAX_WORDS} an entry may hold: keep the reason, cut the rest."
                )
            })
        })
        .collect()
}

pub fn message(path: &Path) -> String {
    format!(
        "{}: docs hold only what has no other source. Put a reason in docs/decisions.md and what an agent starting a harness needs in docs/harness.md; let code, --help, a diagram or the log say the rest.",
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
        AGENTS_MAX_WORDS, DECISION_MAX_WORDS, OVERSEER_MAX_WORDS, agents_over_limit,
        decisions_over_limit, disallowed, overseer_over_limit,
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
