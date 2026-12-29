use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use regex::Regex;

use crate::machine_first::{asked, commits_this_work_started_from};
use crate::test_run::budgets::is_a_units_check;
use crate::{files, sentence_lines, test_items};

pub const ALLOWED: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "README.md",
    HARNESS_ANYTHING,
    ".claude/skills/harness-anything/SKILL.md",
    HARNESS_PAGE,
    "docs/overseer.md",
];
const HARNESS_ANYTHING: &str = ".agents/skills/harness-anything/SKILL.md";
const HARNESS_PAGE: &str = "docs/harness.md";
pub const DELETED_DECISIONS: &str = "docs/decisions.md";
pub const AGENTS_MAX_WORDS: usize = 250;
pub const OVERSEER_MAX_WORDS: usize = 1600;
const HARNESS_MAX_WORDS: usize = 3300;
const HOLDS_THE_HARNESS_LIMIT: &str = "xtask/src/docs_lint.rs";
const HARNESS_LIMIT_IS: &str = "const HARNESS_MAX_WORDS: usize = ";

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

fn harness_over_limit(page: &str) -> Option<String> {
    let count = words(page);
    (count > HARNESS_MAX_WORDS).then(|| {
        format!(
            "{HARNESS_PAGE} is {count} words, over the {HARNESS_MAX_WORDS} it may hold: it says only what code cannot. Put what this change adds at its source instead: a command's --help, the name of a type, a function or a test, an error message, a note in crates/wf/calls, or, for what to use in place of work sessions do by hand, a line of crates/wf/by-hand.txt. In a merge, drop an added paragraph whose source says the same. If no source can say it, take out at least {} words here. No unit may raise the number.",
            count - HARNESS_MAX_WORDS
        )
    })
}

fn harness_limit_in(source: &str) -> Option<usize> {
    let (_, after) = source.split_once(HARNESS_LIMIT_IS)?;
    after.split_once(';')?.0.parse().ok()
}

fn harness_limit_raised(root: &Path, limit: usize) -> anyhow::Result<Option<String>> {
    let mut before = None;
    for commit in commits_this_work_started_from(root)? {
        let source = asked(
            root,
            &["show", &format!("{commit}:{HOLDS_THE_HARNESS_LIMIT}")],
        )?;
        before = before.max(source.as_deref().and_then(harness_limit_in));
    }
    Ok(before.filter(|before| limit > *before).map(|before| {
        format!(
            "HARNESS_MAX_WORDS in {HOLDS_THE_HARNESS_LIMIT} is {limit}, and the default branch has {before}: write {before} there again, and make room in {HARNESS_PAGE} by taking out as much as this change adds. Only a person raises it, outside a unit"
        )
    }))
}

pub fn message(path: &Path) -> String {
    if path == Path::new(DELETED_DECISIONS) {
        return format!(
            "{DELETED_DECISIONS} was deleted and stays deleted: put the reason for a change in its commit message and delete the file. An issue or a review that asks for an entry there is met by the commit message."
        );
    }
    format!(
        "{}: docs hold only what has no other source. Put what a command, a check or a call does at its source: --help, the name of a type, a function or a test, or an error message. Put the reason for a change in its commit message, and what a session needs when it edits certain files in a guide, guides/NAME.md.",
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

fn ambiguous_role(role: &Regex, text: &str) -> bool {
    role.captures_iter(text)
        .any(|hit| hit.name("ambiguous").is_some())
}

fn help_lines(role: &Regex, source: &str) -> Vec<usize> {
    if !source.to_ascii_lowercase().contains("owner") {
        return Vec::new();
    }
    let words = test_items::words(source);
    let mut lines = Vec::new();
    let mut attribute_end = 0;
    for (at, word) in words.iter().enumerate() {
        if word.text == "#"
            && let Some(end) = test_items::attribute_end(&words, at)
        {
            attribute_end = end;
        }
        if !matches!(
            word.text,
            "help"
                | "long_help"
                | "about"
                | "long_about"
                | "after_help"
                | "after_long_help"
                | "before_help"
                | "before_long_help"
                | "help_heading"
                | "override_help"
        ) {
            continue;
        }
        let next = words.get(at + 1).map(|word| word.text);
        let attribute = at < attribute_end && matches!(next, Some("=" | "("));
        let builder = at > 0 && words[at - 1].text == "." && next == Some("(");
        if attribute || builder {
            let start = at + 2;
            let end = test_items::end_of_configured(&words, start, "(");
            for value in &words[start..end] {
                if value.text.contains('"') && ambiguous_role(role, &value.text.replace("\\n", " "))
                {
                    lines.push(value.line_in(source));
                }
            }
        }
    }
    lines
}

fn role_fault(path: &Path, line: usize) -> String {
    format!(
        "{}:{line}: replace 'owner' with 'operator' for the person running this factory, 'a session someone opened' for their session, or 'someone who may approve work' or 'someone who may merge' for the project",
        path.display()
    )
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    check_of(is_a_units_check(), root)
}

fn check_of(a_unit: bool, root: &Path) -> anyhow::Result<()> {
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
        .chain(harness_over_limit(&read(HARNESS_PAGE)?))
        .collect();
    if a_unit {
        faults.extend(harness_limit_raised(root, HARNESS_MAX_WORDS)?);
    }
    for guide in sentence_lines::ONE_SENTENCE_A_LINE {
        faults.extend(sentence_lines::sharing_a_line(guide, &read(guide)?));
    }
    let role = Regex::new(
        r"\bOWNER/REPO\b|\bowner(?:\.acted|-session)\b|`owner`|::Owner\b|(?P<ambiguous>(?i:\bowners?\b))",
    )?;
    for path in &files {
        let relative = path.strip_prefix(root)?;
        if matches!(
            relative.to_str(),
            Some("README.md" | HARNESS_ANYTHING | HARNESS_PAGE | "docs/overseer.md")
        ) {
            for (line, text) in std::fs::read_to_string(path)?.lines().enumerate() {
                if ambiguous_role(&role, text) {
                    faults.push(role_fault(relative, line + 1));
                }
            }
        }
    }
    for path in files::with_extension(root, "rs")? {
        let relative = path.strip_prefix(root)?;
        for line in help_lines(&role, &std::fs::read_to_string(&path)?) {
            faults.push(role_fault(relative, line));
        }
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
        AGENTS_MAX_WORDS, DELETED_DECISIONS, HARNESS_LIMIT_IS, HARNESS_MAX_WORDS, HARNESS_PAGE,
        HOLDS_THE_HARNESS_LIMIT, OVERSEER_MAX_WORDS, agents_over_limit, check, check_of,
        disallowed, harness_limit_in, harness_limit_raised, message, overseer_over_limit,
    };
    use crate::files::tests::Checkout;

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
    fn only_the_named_docs_the_harness_skill_and_guides_pass() {
        let root = Path::new("/w");
        let files: Vec<PathBuf> = [
            "/w/AGENTS.md",
            "/w/CLAUDE.md",
            "/w/docs/decisions.md",
            "/w/docs/harness.md",
            "/w/docs/overseer.md",
            "/w/README.md",
            "/w/.agents/skills/harness-anything/SKILL.md",
            "/w/.claude/skills/harness-anything/SKILL.md",
            "/w/.agents/skills/harness-anything/README.md",
            "/w/.agents/skills/another/SKILL.md",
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
                ".agents/skills/harness-anything/README.md",
                ".agents/skills/another/SKILL.md",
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
    fn docs_and_help_distinguish_the_operator_from_the_project() {
        let root = with_docs("Ask the operator.\n");
        let help = root.path().join("cli.rs");
        std::fs::write(
            &help,
            r##"#[command(
    about = "Ask the owner",
    after_help = format!("An Owner's session for {name}")
)]
#[arg(long_help = r#"The OWNER merges"#)]
Command::new("a").help("Tell the owners");
"##,
        )
        .unwrap();
        let refused = check(root.path()).unwrap_err().to_string();
        for line in [2, 3, 5, 6] {
            assert!(refused.contains(&format!("cli.rs:{line}:")), "{refused}");
        }
        for fix in [
            "operator",
            "session someone opened",
            "someone who may approve work",
            "someone who may merge",
            "project",
        ] {
            assert!(refused.contains(fix), "{refused}");
        }
        std::fs::write(
            &help,
            r#"
#[command(about = "repos/OWNER/REPO, owner.acted and owner-session")]
#[arg(help = "Use `owner`, Factory::owner_check and ask_owner")]
let field = "the owner";
"#,
        )
        .unwrap();
        check(root.path()).unwrap();
        for page in ["README.md", HARNESS_PAGE, "docs/overseer.md"] {
            let file = root.path().join(page);
            std::fs::write(&file, "Use `Merges::Owner`.\nAsk the **owner**.\n").unwrap();
            let refused = check(root.path()).unwrap_err().to_string();
            assert_eq!(refused.lines().count(), 1, "{refused}");
            assert!(refused.contains(&format!("{page}:2:")), "{refused}");
            std::fs::write(file, "Use `Merges::Owner`.\n").unwrap();
        }
        check(root.path()).unwrap();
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
    fn a_paragraph_that_takes_the_harness_page_over_its_limit_is_sent_to_its_source_or_paid_for() {
        let root = with_docs("One stands.\n");
        let page = |words: usize| {
            std::fs::write(root.path().join(HARNESS_PAGE), "word ".repeat(words)).unwrap();
            check(root.path())
        };
        page(HARNESS_MAX_WORDS).unwrap();
        let refused = page(HARNESS_MAX_WORDS + 7).unwrap_err().to_string();
        for part in [
            "docs/harness.md is 3307 words, over the 3300 it may hold",
            "Put what this change adds at its source instead: a command's --help",
            "In a merge, drop an added paragraph whose source says the same",
            "take out at least 7 words here",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }

    #[test]
    fn a_unit_may_lower_the_harness_pages_limit_and_never_raise_it() {
        let own = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(HOLDS_THE_HARNESS_LIMIT),
        )
        .unwrap();
        assert_eq!(harness_limit_in(&own), Some(HARNESS_MAX_WORDS));
        let on_main = format!("{HARNESS_LIMIT_IS}50;\n");
        let checkout = Checkout::on_main(&[(HOLDS_THE_HARNESS_LIMIT, &on_main)]);
        checkout.git(&["switch", "-qc", "unit"]);
        for lower in [49, 50] {
            assert_eq!(harness_limit_raised(checkout.root(), lower).unwrap(), None);
        }
        let refused = harness_limit_raised(checkout.root(), 51).unwrap().unwrap();
        assert!(refused.contains("write 50 there again"), "{refused}");
    }

    #[test]
    fn the_docs_step_refuses_a_raised_harness_limit_in_a_units_check_and_no_other() {
        let on_main = |limit: usize| {
            let source = format!("{HARNESS_LIMIT_IS}{limit};\n");
            let checkout = Checkout::on_main(&[
                (HOLDS_THE_HARNESS_LIMIT, source.as_str()),
                ("AGENTS.md", "One stands.\n"),
                (HARNESS_PAGE, "One stands.\n"),
                ("docs/overseer.md", "One stands.\n"),
            ]);
            checkout.git(&["switch", "-qc", "unit"]);
            checkout
        };
        let lower = HARNESS_MAX_WORDS - 1;
        let raised = on_main(lower);
        let refused = check_of(true, raised.root()).unwrap_err().to_string();
        assert!(
            refused.contains(&format!("write {lower} there again")),
            "{refused}"
        );
        check_of(false, raised.root()).unwrap();
        check_of(true, on_main(HARNESS_MAX_WORDS).root()).unwrap();
    }

    #[test]
    fn a_new_page_is_refused_with_the_sources_and_not_sent_to_another_page() {
        let refused = message(Path::new("docs/lanes.md"));
        assert!(refused.contains("at its source: --help"), "{refused}");
        assert!(!refused.contains(HARNESS_PAGE), "{refused}");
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
