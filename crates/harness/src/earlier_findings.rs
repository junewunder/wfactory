use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use lane::Repo;
use wf::{Cx, FixRound, Workspace};

pub const GATHERED: &str = "earlier-findings.md";
pub const FIXES_BEFORE_IT_IS_GIVEN: usize = 2;

const ABOUT: &str = "# Every fix the reviews of this try asked for

The rounds go over all attempts since the try began, oldest first. A later commit may have settled a finding, so check it against the code. A file that comes up again often holds another case of the same rule: look for every case of it, not only the one named last.";
const SHARED: &str = "## Files named by more than one review";
const NOTHING_SHARED: &str = "None.";

pub fn gather_from_the_second_fix(cx: &mut Cx<'_>) {
    let repo = cx.repo().clone();
    cx.gather_after_fixes(FIXES_BEFORE_IT_IS_GIVEN, GATHERED, move |rounds, tree| {
        render(rounds, &repo, tree)
    });
}

fn render(rounds: &[FixRound], repo: &Repo, tree: &Workspace) -> Result<String, String> {
    let files = Files::of(rounds, repo, tree)?;
    let mut named_in: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut told = Vec::new();
    for ((round, asked), at_commit) in (1..).zip(rounds).zip(&files.at_each_round) {
        for file in files_named(&asked.findings, at_commit, &files.known, &tree.path) {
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

struct Files {
    at_each_round: Vec<BTreeSet<String>>,
    known: BTreeSet<String>,
}

impl Files {
    fn of(rounds: &[FixRound], repo: &Repo, tree: &Workspace) -> Result<Files, String> {
        let mut at_each_round = Vec::new();
        let mut meets_its_base_at = BTreeSet::new();
        for asked in rounds {
            let (commit, files) = match files_at(&tree.path, &asked.commit) {
                Ok(files) => (asked.commit.clone(), files),
                Err(_) => {
                    let head = git(&tree.path, &["rev-parse", "HEAD"])?.trim().to_owned();
                    let files = files_at(&tree.path, &head)?;
                    (head, files)
                }
            };
            let start = repo
                .own_changes_start(&tree.base, &commit)
                .map_err(|error| error.to_string())?;
            meets_its_base_at.insert(start);
            at_each_round.push(files);
        }
        let mut known: BTreeSet<String> = at_each_round.iter().flatten().cloned().collect();
        for start in &meets_its_base_at {
            known.extend(files_at(&tree.path, start)?);
        }
        Ok(Files {
            at_each_round,
            known,
        })
    }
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

fn files_named<'f>(
    findings: &str,
    at_commit: &'f BTreeSet<String>,
    known: &'f BTreeSet<String>,
    tree: &Path,
) -> BTreeSet<&'f str> {
    let work_trees = tree.parent().and_then(Path::to_str);
    findings
        .split(|c: char| !(c.is_alphanumeric() || "_-./".contains(c)))
        .map(|word| word.trim_end_matches('.'))
        .map(|word| {
            work_trees
                .and_then(|trees| in_a_work_tree(word, trees))
                .unwrap_or(word)
        })
        .filter_map(|word| file_meant(word.trim_start_matches("./"), at_commit, known))
        .collect()
}

fn in_a_work_tree<'w>(word: &'w str, work_trees: &str) -> Option<&'w str> {
    let below = word.strip_prefix(work_trees)?.strip_prefix('/')?;
    below.split_once('/').map(|(_, file)| file)
}

fn file_meant<'f>(
    word: &str,
    at_commit: &'f BTreeSet<String>,
    known: &'f BTreeSet<String>,
) -> Option<&'f str> {
    let whole_path = at_commit
        .get(word)
        .or_else(|| known.get(word).filter(|_| word.contains('/')));
    if let Some(file) = whole_path {
        return Some(file);
    }
    match files_ending_in(word, at_commit)[..] {
        [] => {
            known
                .get(word)
                .map(String::as_str)
                .or_else(|| match files_ending_in(word, known)[..] {
                    [only] => Some(only),
                    _ => None,
                })
        }
        [only] => Some(only),
        _ => None,
    }
}

fn files_ending_in<'f>(word: &str, files: &'f BTreeSet<String>) -> Vec<&'f str> {
    if !word.contains(['.', '/']) {
        return Vec::new();
    }
    files
        .iter()
        .filter(|file| {
            file.strip_suffix(word)
                .is_some_and(|directory| directory.ends_with('/'))
        })
        .map(String::as_str)
        .collect()
}

fn files_at(tree: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    let listed = git(
        tree,
        &["ls-tree", "-r", "-z", "--name-only", "--full-tree", commit],
    )?;
    Ok(listed.split_terminator('\0').map(String::from).collect())
}

fn git(tree: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
            let named: Vec<&str> = files_named(findings, &files, &files, tree)
                .into_iter()
                .collect();
            assert_eq!(named, meant, "{findings}");
        }
    }

    #[test]
    fn a_name_the_reviewed_commit_does_not_settle_is_looked_for_in_every_known_file() {
        let set = |files: &[&str]| -> BTreeSet<String> {
            files.iter().map(|file| (*file).to_owned()).collect()
        };
        let at_commit = set(&["bell/src/ring.rs", "bell/src/lib.rs", "lamp/src/lib.rs"]);
        let mut known = set(&["bell/tests/ring.rs", "src/ring.rs", "lib.rs", "bell/dim.rs"]);
        known.extend(at_commit.iter().cloned());
        for (word, meant) in [
            ("bell/tests/ring.rs", Some("bell/tests/ring.rs")),
            ("src/ring.rs", Some("src/ring.rs")),
            ("ring.rs", Some("bell/src/ring.rs")),
            ("dim.rs", Some("bell/dim.rs")),
            ("lib.rs", None),
        ] {
            assert_eq!(file_meant(word, &at_commit, &known), meant, "{word}");
        }
    }

    struct Change {
        dir: tempfile::TempDir,
        base: String,
    }

    impl Change {
        fn to(files: &[&str]) -> Change {
            let dir = tempfile::tempdir().unwrap();
            git(dir.path(), &["init", "-q"]).unwrap();
            for file in files {
                let path = dir.path().join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, file).unwrap();
            }
            let mut change = Change {
                dir,
                base: String::new(),
            };
            change.base = change.commit();
            change
        }

        fn commit(&self) -> String {
            let tree = self.dir.path();
            git(tree, &["add", "-A"]).unwrap();
            let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
            let commit = ["commit", "-q", "--allow-empty", "-m", "change"];
            git(tree, &[&who[..], &commit[..]].concat()).unwrap();
            git(tree, &["rev-parse", "HEAD"]).unwrap().trim().to_owned()
        }

        fn without(&self, file: &str) -> String {
            std::fs::remove_file(self.dir.path().join(file)).unwrap();
            self.commit()
        }

        fn shared(&self, rounds: &[(&str, &str)]) -> String {
            let rounds: Vec<FixRound> = rounds
                .iter()
                .map(|(commit, findings)| FixRound {
                    attempt: 1,
                    commit: (*commit).to_owned(),
                    findings: (*findings).to_owned(),
                })
                .collect();
            let tree = Workspace {
                path: self.dir.path().to_path_buf(),
                branch: String::from("change"),
                base: self.base.clone(),
                head: self.base.clone(),
                held_by: None,
            };
            let text = render(&rounds, &Repo::new(self.dir.path()), &tree).unwrap();
            let (_, below) = text.split_once(SHARED).unwrap();
            let (shared, _) = below.split_once("## Round 1,").unwrap();
            shared.trim().to_owned()
        }
    }

    const RING_TESTS: &str = "crates/bell/tests/ring.rs";
    const RING: &str = "crates/bell/src/ring.rs";

    #[test]
    fn a_file_deleted_before_the_first_review_is_shared_by_the_reviews_that_miss_it() {
        let change = Change::to(&[RING_TESTS, RING]);
        let first = change.without(RING_TESTS);
        let second = change.commit();
        assert_eq!(
            change.shared(&[
                (&first, "crates/bell/tests/ring.rs was removed."),
                (&second, "crates/bell/tests/ring.rs is still gone."),
            ]),
            format!("- `{RING_TESTS}`: 2 reviews, in rounds 1, 2")
        );
    }

    #[test]
    fn a_file_deleted_between_two_reviews_is_shared_by_both() {
        let change = Change::to(&[RING, "Cargo.toml"]);
        let first = change.commit();
        let second = change.without(RING);
        assert_eq!(
            change.shared(&[
                (&first, "crates/bell/src/ring.rs:3 rings twice."),
                (&second, "Why is ring.rs gone?"),
            ]),
            format!("- `{RING}`: 2 reviews, in rounds 1, 2")
        );
    }

    #[test]
    fn a_review_of_a_commit_that_is_gone_is_read_with_the_files_of_the_head_and_its_base() {
        let change = Change::to(&[RING_TESTS, RING]);
        let head = change.without(RING_TESTS);
        let gone = "0123456789012345678901234567890123456789";
        assert_eq!(
            change.shared(&[
                (gone, "crates/bell/tests/ring.rs was removed."),
                (&head, "crates/bell/tests/ring.rs is still gone."),
            ]),
            format!("- `{RING_TESTS}`: 2 reviews, in rounds 1, 2")
        );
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
