use std::path::Path;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{Unit, UnitId};

use crate::git::Git;
use crate::session::SESSION_STEP;
use crate::workspace::{TIP_STEP, WORKSPACE_STEP};
use crate::{Cx, Error, Workspace};

const REPORT_CHARS: usize = 80;
const CUT: char = '…';

fn first_title(unit: UnitId, title: &str) -> String {
    format!("unit {unit}: {title}")
}

fn is_a_title_of(unit: UnitId, subject: &str) -> bool {
    subject
        .strip_prefix(&format!("unit {unit}"))
        .is_some_and(|rest| rest.starts_with([':', ',']))
}

pub(crate) fn later_title(
    store: &Store,
    unit: UnitId,
    attempt: u32,
    up_to_seq: Option<u32>,
    said: &str,
) -> Result<String, Error> {
    let session: u32 = store.sql()?.query_row(
        "SELECT count(*) FROM effect
         WHERE unit = ?1 AND attempt = ?2 AND kind = ?3 AND (?4 IS NULL OR seq <= ?4)",
        params![unit.0, attempt, SESSION_STEP, up_to_seq],
        |row| row.get(0),
    )?;
    Ok(match session {
        0 => format!("unit {unit}, attempt {attempt}: {said}"),
        _ => format!("unit {unit}, attempt {attempt}, session {session}: {said}"),
    })
}

pub(crate) fn left_work_title(
    store: &Store,
    git: &Git<'_>,
    tree: &Path,
    unit: &Unit,
    attempt: u32,
) -> Result<String, Error> {
    let base: Option<String> = store
        .sql()?
        .query_row(
            "SELECT json_extract(result, '$.base') FROM effect
             WHERE unit = ?1 AND attempt <= ?2 AND kind IN (?3, ?4) AND result IS NOT NULL
             ORDER BY attempt DESC, seq DESC LIMIT 1",
            params![unit.id.0, attempt, WORKSPACE_STEP, TIP_STEP],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let on_the_tree = match base {
        Some(base) => has_a_title_in(git, tree, unit.id, &["HEAD", &format!("^{base}")])?,
        None => false,
    };
    if on_the_tree || a_session_committed(store, git, tree, unit.id, attempt, None)? {
        later_title(store, unit.id, attempt, None, &unit.title)
    } else {
        Ok(first_title(unit.id, &unit.title))
    }
}

pub(crate) fn has_a_title_in(
    git: &Git<'_>,
    dir: &Path,
    unit: UnitId,
    commits: &[&str],
) -> Result<bool, Error> {
    let mut args = vec![
        "log",
        "--no-show-signature",
        "--format=%s",
        "--ignore-missing",
    ];
    args.extend(commits);
    let subjects = git.run(dir, &args)?;
    Ok(subjects.lines().any(|subject| is_a_title_of(unit, subject)))
}

fn a_session_committed(
    store: &Store,
    git: &Git<'_>,
    dir: &Path,
    unit: UnitId,
    attempt: u32,
    before_seq: Option<u32>,
) -> Result<bool, Error> {
    let made: Vec<String> = store
        .sql()?
        .prepare(
            "SELECT DISTINCT coalesce(json_extract(result, '$.commit'),
                                      json_extract(result, '$.kept')) AS made
             FROM effect
             WHERE unit = ?1
               AND (attempt < ?2 OR (attempt = ?2 AND (?3 IS NULL OR seq < ?3)))
               AND kind = ?4 AND made IS NOT NULL",
        )?
        .query_map(params![unit.0, attempt, before_seq, SESSION_STEP], |row| {
            row.get(0)
        })?
        .collect::<Result<_, _>>()?;
    if made.is_empty() {
        return Ok(false);
    }
    let mut look = vec!["--no-walk"];
    look.extend(made.iter().map(String::as_str));
    has_a_title_in(git, dir, unit, &look)
}

impl Cx<'_> {
    pub(crate) fn commit_title(
        &self,
        workspace: &Workspace,
        seq: u32,
        report: &str,
    ) -> Result<String, Error> {
        if self.has_a_commit_before(workspace, seq)? {
            self.later_commit_title(seq, report)
        } else {
            Ok(first_title(self.unit.id, &self.unit.title))
        }
    }

    pub(crate) fn later_commit_title(&self, seq: u32, report: &str) -> Result<String, Error> {
        let said = start_of_report(report).unwrap_or_else(|| self.unit.title.clone());
        later_title(self.store, self.unit.id, self.attempt, Some(seq), &said)
    }

    pub(crate) fn kept_branch_title(
        &self,
        branch: &str,
        base: &str,
        tips: [&str; 2],
    ) -> Result<String, Error> {
        let unit = self.unit.id;
        let not_base = format!("^{base}");
        let commits = [tips[0], tips[1], &not_base];
        if !has_a_title_in(&self.git(), &self.repo.root, unit, &commits)? {
            return Ok(first_title(unit, &self.unit.title));
        }
        let left_by: Option<u32> = self.store.sql()?.query_row(
            "SELECT max(attempt) FROM effect WHERE unit = ?1 AND attempt < ?2 AND kind = ?3",
            params![unit.0, self.attempt, SESSION_STEP],
            |row| row.get(0),
        )?;
        let said = format!("Keep the work left on {branch}");
        later_title(
            self.store,
            unit,
            left_by.unwrap_or(self.attempt),
            None,
            &said,
        )
    }

    fn has_a_commit_before(&self, workspace: &Workspace, seq: u32) -> Result<bool, Error> {
        let (git, unit) = (self.git(), self.unit.id);
        let before_the_attempt = format!("{}..{}", workspace.base, workspace.head);
        Ok(
            has_a_title_in(&git, &workspace.path, unit, &[&before_the_attempt])?
                || a_session_committed(
                    self.store,
                    &git,
                    &workspace.path,
                    unit,
                    self.attempt,
                    Some(seq),
                )?,
        )
    }
}

fn start_of_report(report: &str) -> Option<String> {
    let mut heading = None;
    let mut block = String::new();
    let mut not_prose = 0_u32;
    for event in Parser::new_ext(report, Options::ENABLE_TABLES) {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Table(_)) => not_prose += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Table) => not_prose -= 1,
            _ if not_prose > 0 => continue,
            Event::Text(words) | Event::InlineHtml(words) => {
                block.push_str(&words);
                continue;
            }
            Event::Code(words) => {
                block.push_str(&format!("`{words}`"));
                continue;
            }
            Event::SoftBreak | Event::HardBreak => {
                block.push(' ');
                continue;
            }
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Link { .. } | Tag::Image { .. })
            | Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Link | TagEnd::Image) => {
                continue;
            }
            Event::End(TagEnd::Heading(_)) => {
                heading = heading.or(sentence_in(&std::mem::take(&mut block)));
            }
            _ => {}
        }
        if let Some(said) = sentence_in(&std::mem::take(&mut block)) {
            return Some(said);
        }
    }
    heading
}

fn sentence_in(block: &str) -> Option<String> {
    let line = block
        .replace(char::is_control, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let sentence = first_sentence(&line);
    sentence
        .contains(char::is_alphanumeric)
        .then(|| cut_between_words(sentence))
}

fn first_sentence(line: &str) -> &str {
    for (at, _) in line.match_indices(['.', '?', '!']) {
        let after = line[at + 1..].trim_start_matches([')', '"', '\'', '”', '’']);
        let next = after.strip_prefix(' ').map(|next| next.chars().next());
        let ends = after.is_empty() || matches!(next, Some(Some(next)) if !next.is_lowercase());
        if ends {
            return line[..line.len() - after.len()].trim_end_matches('.');
        }
    }
    line
}

fn cut_between_words(sentence: &str) -> String {
    let Some((end, _)) = sentence.char_indices().nth(REPORT_CHARS) else {
        return sentence.to_owned();
    };
    let kept = &sentence[..end];
    let whole_words = if sentence[end..].starts_with(' ') {
        kept
    } else {
        kept.rsplit_once(' ').map_or(kept, |(whole, _)| whole)
    };
    format!(
        "{}{CUT}",
        whole_words.trim_end_matches([' ', ',', ';', ':'])
    )
}

#[cfg(test)]
mod tests {
    use tracker::UnitId;

    use super::{CUT, REPORT_CHARS, is_a_title_of, start_of_report};

    #[test]
    fn a_report_is_titled_by_its_first_sentence_whatever_stands_before_it() {
        for (report, said) in [
            ("Fixed the greeting. Then more.", "Fixed the greeting"),
            ("\n\n  \nFixed the greeting.\n", "Fixed the greeting"),
            ("# Summary\n\nFixed the greeting.", "Fixed the greeting"),
            (
                "Summary\n=======\nFixed the greeting.",
                "Fixed the greeting",
            ),
            (
                "```rust\nfn a() {}\n```\nFixed the greeting.",
                "Fixed the greeting",
            ),
            ("~~~\n# no. Heading\n~~~\n\nFixed it", "Fixed it"),
            ("| a | b |\n|---|---|\n| c | d |\n\nFixed it", "Fixed it"),
            ("---\n\n<!-- note -->\n\nFixed it", "Fixed it"),
            (
                "- **Fixed** the [greeting](https://o.test).\n- More",
                "Fixed the greeting",
            ),
            (
                "Fixed the\ngreeting in `src/a.rs`\nand b.rs. Then",
                "Fixed the greeting in `src/a.rs` and b.rs",
            ),
            (
                "It takes a `Vec`, e.g. one of three. Then",
                "It takes a `Vec`, e.g. one of three",
            ),
            ("Does it pass? Yes", "Does it pass?"),
            ("# Only a heading\n\n```\ncode\n```", "Only a heading"),
        ] {
            assert_eq!(start_of_report(report).as_deref(), Some(said), "{report:?}");
        }
    }

    #[test]
    fn a_report_that_says_nothing_in_prose_gives_no_title() {
        for report in ["", " \n\t\n", "---", "```\nFixed it.\n```", "...", "#"] {
            assert_eq!(start_of_report(report), None, "{report:?}");
        }
    }

    #[test]
    fn a_long_sentence_is_cut_between_words_and_never_inside_a_character() {
        let words = "grüße ".repeat(40);
        let said = start_of_report(&words).unwrap();
        assert!(said.chars().count() <= REPORT_CHARS + 1, "{said}");
        assert!(said.ends_with(&format!("grüße{CUT}")), "{said}");
        let one_word = "語".repeat(200);
        let said = start_of_report(&one_word).unwrap();
        assert_eq!(said, format!("{}{CUT}", "語".repeat(REPORT_CHARS)));
        let fits = "語".repeat(REPORT_CHARS);
        assert_eq!(start_of_report(&fits), Some(fits));
    }

    #[test]
    fn a_title_of_the_unit_is_told_from_those_of_others() {
        for (subject, is_its) in [
            ("unit 1: Greet", true),
            ("unit 1, attempt 2, session 1: Greet", true),
            ("unit 12: Greet", false),
            ("Take unit 1: Greet", false),
        ] {
            assert_eq!(is_a_title_of(UnitId(1), subject), is_its, "{subject}");
        }
    }
}
