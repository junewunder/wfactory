use std::io;
use std::path::Path;

use super::entries::repeats_a_name;
use super::{Piece, conflicts};

const GOES_BACK: [&str; 12] = [
    "it", "its", "they", "their", "them", "this", "that", "these", "those", "both", "each",
    "neither",
];
const OPENS_A_BLOCK: [&str; 4] = ["- ", "* ", "#", "|"];

pub fn merged(tree: &Path, sides: [&str; 3]) -> io::Result<Option<String>> {
    let [base, _, pr] = sides;
    Ok(conflicts(tree, sides)?
        .and_then(joined)
        .filter(|joined| !repeats_a_name([joined, base, pr].map(sentences))))
}

fn sentences(text: &str) -> Vec<&str> {
    text.lines()
        .map(|line| line.trim_end_matches("\\n").trim())
        .filter(|line| !line.is_empty())
        .collect()
}

fn joined(pieces: Vec<Piece>) -> Option<String> {
    let mut text = String::new();
    for piece in pieces {
        match piece {
            Piece::Agreed(agreed) => text.push_str(&agreed),
            Piece::Conflict { base, ancestor, pr } => {
                text.push_str(&both([&base, &ancestor, &pr])?);
            }
        }
    }
    Some(text)
}

fn both([base, ancestor, pr]: [&str; 3]) -> Option<String> {
    if ancestor.is_empty() {
        return in_order(base, pr);
    }
    beside(base, ancestor, pr).or_else(|| beside(pr, ancestor, base))
}

fn beside(changed: &str, ancestor: &str, other: &str) -> Option<String> {
    if changed.trim().is_empty() {
        return None;
    }
    if let Some(added) = other.strip_prefix(ancestor) {
        let (_, more) = changed.split_once('\n')?;
        let stays_below = opens(added) || !holds_a_block(more) && !goes_back(added);
        return stays_below.then(|| format!("{changed}{added}"));
    }
    let added = other.strip_suffix(ancestor)?;
    let stays_above = opens(changed) || !holds_a_block(added) && !goes_back(changed);
    stays_above.then(|| format!("{added}{changed}"))
}

fn in_order(base: &str, pr: &str) -> Option<String> {
    let [one, other] = [base, pr].map(|side| (opens(side), holds_a_block(side), goes_back(side)));
    let base_first = format!("{base}{pr}");
    let pr_first = format!("{pr}{base}");
    match (one, other) {
        ((true, ..), (true, ..)) => Some(base_first),
        ((false, false, _), (true, ..)) => Some(base_first),
        ((true, ..), (false, false, _)) => Some(pr_first),
        ((false, false, _), (false, false, false)) => Some(base_first),
        ((false, false, false), (false, false, true)) => Some(pr_first),
        _ => None,
    }
}

fn opens(added: &str) -> bool {
    added.lines().next().is_none_or(opens_a_block)
}

fn holds_a_block(added: &str) -> bool {
    added.lines().any(opens_a_block)
}

fn opens_a_block(line: &str) -> bool {
    let line = line.trim_start();
    let numbered = line.trim_start_matches(|digit: char| digit.is_ascii_digit());
    line.is_empty()
        || OPENS_A_BLOCK.iter().any(|mark| line.starts_with(mark))
        || numbered.len() < line.len() && numbered.starts_with(". ")
}

fn goes_back(added: &str) -> bool {
    let first = added
        .split(|letter: char| !letter.is_alphanumeric())
        .find(|word| !word.is_empty())
        .unwrap_or_default()
        .to_lowercase();
    GOES_BACK.contains(&first.as_str())
}

pub fn merged_literal(tree: &Path, sides: [&str; 3]) -> io::Result<Option<String>> {
    let [Some(base), Some(ancestor), Some(pr)] = sides.map(|side| {
        side.strip_prefix('"')
            .and_then(|side| side.strip_suffix('"'))
            .filter(|side| !side.contains('\n'))
            .map(a_clause_a_line)
    }) else {
        return Ok(None);
    };
    let merged = merged(tree, [&base, &ancestor, &pr])?;
    Ok(merged.map(|clauses| format!("\"{}\"", clauses.replace('\n', "").trim_end())))
}

fn a_clause_a_line(text: &str) -> String {
    let mut clauses = String::new();
    let mut letters = text.chars().peekable();
    let mut ends = false;
    while let Some(letter) = letters.next() {
        clauses.push(letter);
        if letter == ' ' && ends || clauses.ends_with("\\n") {
            clauses.push('\n');
        }
        ends = matches!(letter, '.' | ';' | '?' | '!') && letters.peek() == Some(&' ');
    }
    clauses.push_str(" \n");
    clauses
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guide(ancestor: &str, base: &str, pr: &str) -> io::Result<Option<String>> {
        let dir = tempfile::tempdir()?;
        std::process::Command::new("git")
            .current_dir(dir.path())
            .args(["init", "-q"])
            .status()?;
        merged(dir.path(), [base, ancestor, pr])
    }

    const ITEM: &str = "- A lane takes a unit.\n- A lander lands it.\n";

    fn below_the_lane(added: &str) -> String {
        ITEM.replace("unit.\n", &format!("unit.\n{added}"))
    }

    #[test]
    fn sentences_and_items_added_at_one_place_are_both_kept_base_first() -> io::Result<()> {
        for (base, pr) in [
            ("  One stands.\n", "  Two stands.\n"),
            ("- One.\n  More of one.\n", "- Two.\n  More of two.\n"),
            ("  It stands.\n", "- Two.\n"),
        ] {
            assert_eq!(
                guide(ITEM, &below_the_lane(base), &below_the_lane(pr))?,
                Some(below_the_lane(&format!("{base}{pr}")))
            );
        }
        Ok(())
    }

    #[test]
    fn a_sentence_that_goes_on_from_the_line_above_stays_right_below_it() -> io::Result<()> {
        for (base, pr) in [
            ("- One.\n", "  More of the lane.\n"),
            ("  One stands.\n", "  It works alone.\n"),
        ] {
            assert_eq!(
                guide(ITEM, &below_the_lane(base), &below_the_lane(pr))?,
                Some(below_the_lane(&format!("{pr}{base}")))
            );
        }
        Ok(())
    }

    #[test]
    fn an_addition_beside_a_changed_sentence_is_kept_with_it() -> io::Result<()> {
        assert_eq!(
            guide(
                ITEM,
                &ITEM.replace("takes a unit", "claims a unit"),
                &below_the_lane("  One stands.\n"),
            )?,
            Some(below_the_lane("  One stands.\n").replace("takes a unit", "claims a unit"))
        );
        Ok(())
    }

    #[test]
    fn a_sentence_both_sides_added_is_left_to_the_session() -> io::Result<()> {
        let one = below_the_lane("  One stands.\n");
        for (base, pr) in [
            (
                below_the_lane("  One stands.\n  Two stands.\n"),
                below_the_lane("  One stands.\n  Three stands.\n"),
            ),
            (one.replace("takes a unit", "claims a unit"), one.clone()),
            (one.clone(), one.replace("takes a unit", "claims a unit")),
        ] {
            assert_eq!(guide(ITEM, &base, &pr)?, None, "{base}{pr}");
        }
        Ok(())
    }

    #[test]
    fn what_could_change_the_meaning_is_left_to_the_session() -> io::Result<()> {
        for (base, pr) in [
            (
                below_the_lane("  It waits.\n"),
                below_the_lane("  It stops.\n"),
            ),
            (
                ITEM.replace("takes a unit", "claims a unit"),
                ITEM.replace("takes a unit", "holds a unit"),
            ),
            (
                ITEM.replace("- A lane takes a unit.\n", ""),
                below_the_lane("  One stands.\n"),
            ),
            (
                ITEM.replace("takes a unit", "claims a unit"),
                below_the_lane("  It waits.\n"),
            ),
        ] {
            assert_eq!(guide(ITEM, &base, &pr)?, None, "{base}{pr}");
        }
        Ok(())
    }
}
