use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use wf::{Cx, FixRound};

pub const GATHERED: &str = "earlier-findings.md";
pub const FIXES_BEFORE_IT_IS_GIVEN: usize = 2;

const ABOUT: &str = "# Every fix the reviews of this unit asked for

The rounds go over all attempts, oldest first. A later commit may have settled a finding, so check it against the code. A file that comes up again often holds another case of the same rule: look for every case of it, not only the one named last.";
const SHARED: &str = "## Files named by more than one review";
const NOTHING_SHARED: &str = "None.";

pub fn gather_from_the_second_fix(cx: &mut Cx<'_>) {
    cx.gather_after_fixes(FIXES_BEFORE_IT_IS_GIVEN, GATHERED, |rounds, tree| {
        render(rounds, &tree.path)
    });
}

fn render(rounds: &[FixRound], tree: &Path) -> Result<String, String> {
    let mut named_in: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut told = Vec::new();
    for (round, asked) in (1..).zip(rounds) {
        let files = files_at(tree, &asked.commit).or_else(|_| files_at(tree, "HEAD"))?;
        for file in files_named(&asked.findings, &files, tree) {
            named_in.entry(file.to_owned()).or_default().push(round);
        }
        told.push(format!(
            "## Round {round}, attempt {}, commit {}\n\n{}",
            asked.attempt,
            asked.commit,
            asked.findings.trim()
        ));
    }
    Ok(format!(
        "{ABOUT}\n\n{SHARED}\n\n{}\n\n{}\n",
        shared(named_in),
        told.join("\n\n")
    ))
}

fn shared(named_in: BTreeMap<String, Vec<usize>>) -> String {
    let mut shared: Vec<(String, Vec<usize>)> = named_in
        .into_iter()
        .filter(|(_, rounds)| rounds.len() > 1)
        .collect();
    if shared.is_empty() {
        return NOTHING_SHARED.to_owned();
    }
    shared.sort_by_key(|(_, rounds)| Reverse(rounds.len()));
    let lines: Vec<String> = shared
        .iter()
        .map(|(file, rounds)| {
            let which: Vec<String> = rounds.iter().map(usize::to_string).collect();
            format!(
                "- `{file}`: {} reviews, in rounds {}",
                rounds.len(),
                which.join(", ")
            )
        })
        .collect();
    lines.join("\n")
}

fn files_named<'f>(findings: &str, files: &'f BTreeSet<String>, tree: &Path) -> BTreeSet<&'f str> {
    let work_trees = tree.parent().and_then(Path::to_str);
    findings
        .split(|c: char| !(c.is_alphanumeric() || "_-./".contains(c)))
        .map(|word| word.trim_end_matches('.'))
        .map(|word| {
            work_trees
                .and_then(|trees| in_a_work_tree(word, trees))
                .unwrap_or(word)
        })
        .filter_map(|word| file_meant(word.trim_start_matches("./"), files))
        .collect()
}

fn in_a_work_tree<'w>(word: &'w str, work_trees: &str) -> Option<&'w str> {
    let below = word.strip_prefix(work_trees)?.strip_prefix('/')?;
    below.split_once('/').map(|(_, file)| file)
}

fn file_meant<'f>(word: &str, files: &'f BTreeSet<String>) -> Option<&'f str> {
    if let Some(file) = files.get(word) {
        return Some(file);
    }
    if !word.contains(['.', '/']) {
        return None;
    }
    let mut ending_so = files.iter().filter(|file| {
        file.strip_suffix(word)
            .is_some_and(|directory| directory.ends_with('/'))
    });
    match (ending_so.next(), ending_so.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

fn files_at(tree: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(["ls-tree", "-r", "-z", "--name-only", "--full-tree"])
        .arg(commit)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git cannot list the files of {commit}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_known_by_its_path_its_only_name_or_its_place_in_any_attempts_tree() {
        let files = BTreeSet::from(
            [
                "Cargo.toml",
                "crates/bell/Cargo.toml",
                "crates/bell/src/lib.rs",
                "crates/bell/src/ring.rs",
                "crates/lamp/src/lib.rs",
                "tools/check",
            ]
            .map(String::from),
        );
        let tree = Path::new("/made/up/work/unit-7-a2");
        for (findings, meant) in [
            (
                "`crates/bell/src/ring.rs:12` rings twice",
                vec!["crates/bell/src/ring.rs"],
            ),
            (
                "It is wrong in ./crates/bell/src/ring.rs.",
                vec!["crates/bell/src/ring.rs"],
            ),
            ("ring.rs:12-14 rings", vec!["crates/bell/src/ring.rs"]),
            (
                "see (bell/src/lib.rs) and **Cargo.toml**",
                vec!["Cargo.toml", "crates/bell/src/lib.rs"],
            ),
            (
                "/made/up/work/unit-7-a1/crates/lamp/src/lib.rs:3",
                vec!["crates/lamp/src/lib.rs"],
            ),
            ("lib.rs is one of two files", vec![]),
            ("run the check, call bell.ring()", vec![]),
            ("/elsewhere/Cargo.toml and spring.rs", vec![]),
        ] {
            let named: Vec<&str> = files_named(findings, &files, tree).into_iter().collect();
            assert_eq!(named, meant, "{findings}");
        }
    }

    #[test]
    fn the_file_most_reviews_named_comes_first() {
        let named_in = [
            ("a.rs", vec![1, 3]),
            ("b.rs", vec![2]),
            ("c.rs", vec![1, 2, 3]),
        ]
        .map(|(file, rounds)| (file.to_owned(), rounds));
        assert_eq!(
            shared(BTreeMap::from(named_in)),
            "- `c.rs`: 3 reviews, in rounds 1, 2, 3\n- `a.rs`: 2 reviews, in rounds 1, 3"
        );
        assert_eq!(shared(BTreeMap::new()), NOTHING_SHARED);
    }
}
