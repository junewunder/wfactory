use std::path::Path;

use anyhow::bail;

use crate::files;
use crate::program_lint::is_test_file;
use crate::test_items::{regions, words};

const ABSOLUTE: &str = "--path-format";
const LISTS: &str = "worktree list";
const OPTIONS_OF_A_LIST: [&str; 2] = ["-z", "--porcelain"];
const ASK_IN_ONE_PLACE: [&str; 2] = ["crates/git-places/", "xtask/src/git_places_lint.rs"];
const START_BEFORE_ANY_WF: [&str; 3] = [
    "crates/wf/src/install/",
    "crates/harness/hook.sh",
    "crates/harness/mcp.sh",
];

pub const MESSAGE: &str = "git is asked here for a path or for its work trees with an option that an older git may lack: ask with git_places::absolute, or with git_places::LISTS_TREES and read the answer with git_places::listed_trees, so that one place knows which git wf needs";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    Both,
    TheList,
}

impl Refuses {
    fn at(relative: &Path) -> Option<Refuses> {
        let is_below = |places: &[&str]| places.iter().any(|place| relative.starts_with(place));
        let is_a_script = relative.extension().is_some_and(|found| found == "sh");
        if is_test_file(relative) || is_below(&ASK_IN_ONE_PLACE) {
            None
        } else if is_a_script && is_below(&START_BEFORE_ANY_WF) {
            Some(Refuses::TheList)
        } else {
            Some(Refuses::Both)
        }
    }

    fn refuses(self, said: &str) -> bool {
        self == Refuses::Both && said.contains(ABSOLUTE)
            || said.match_indices(LISTS).any(|(at, _)| {
                said[at..]
                    .split_whitespace()
                    .any(|word| OPTIONS_OF_A_LIST.contains(&word))
            })
    }
}

fn asked_in_rust(source: &str, refuses: Refuses) -> Vec<usize> {
    let words = words(source);
    let tests = regions(source).tests;
    let said = |text: &'_ str| text.trim_matches('"').to_owned();
    (0..words.len())
        .filter(|at| words[*at].text.contains('"'))
        .filter(|at| !tests.iter().any(|region| words[*at].starts_in(region)))
        .filter(|at| {
            let begins = &words[*at..];
            let is_a_list = begins[0].text == "\"worktree\"";
            let together: Vec<String> = begins
                .iter()
                .take(if is_a_list { begins.len() } else { 1 })
                .step_by(2)
                .take_while(|word| word.text.starts_with('"') || !is_a_list)
                .map(|word| said(word.text))
                .collect();
            refuses.refuses(&together.join(" "))
        })
        .map(|at| words[at].line_in(source))
        .collect()
}

fn asked_in_a_script(source: &str, refuses: Refuses) -> Vec<usize> {
    source
        .lines()
        .enumerate()
        .filter(|(_, line)| refuses.refuses(line))
        .map(|(at, _)| at + 1)
        .collect()
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let mut found = Vec::new();
    for (extension, asked) in [
        ("rs", asked_in_rust as fn(&str, Refuses) -> Vec<usize>),
        ("sh", asked_in_a_script),
    ] {
        for path in files::with_extension(root, extension)? {
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let Some(refuses) = Refuses::at(relative) else {
                continue;
            };
            let lines = asked(&std::fs::read_to_string(&path)?, refuses);
            found.extend(
                lines
                    .iter()
                    .map(|line| format!("{}:{line}", relative.display())),
            );
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    bail!("{}: {MESSAGE}", found.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::Checkout;

    #[test]
    fn either_option_is_found_however_it_is_written() {
        for source in [
            "git(&[\"rev-parse\", \"--path-format=absolute\", which]);",
            "sh(\"git rev-parse --path-format=absolute --git-dir\");",
            "git(&[\"worktree\",\n\"list\",\n\"--porcelain\",\n\"-z\"]);",
            "git(&[\"worktree\", \"list\", \"--porcelain\"]);",
            "sh(r\"git worktree list --porcelain -z\");",
        ] {
            assert_eq!(asked_in_rust(source, Refuses::Both), [1], "{source}");
        }
    }

    #[test]
    fn a_question_every_git_answers_the_same_way_is_not_found() {
        for source in [
            "git(&[\"rev-parse\", \"--show-toplevel\"]);",
            "git(&[\"worktree\", \"list\"]);",
            "git(&[\"worktree\", \"add\", \"-q\", path]);",
            "both(&[\"worktree\", \"list\"], &[\"ls-files\", \"-z\"]);",
            "sh(\"git worktree list; git ls-files\");",
            "git(&[\"status\", \"--porcelain\", \"-z\"]);",
            "#[cfg(test)]\nmod tests { const A: &str = \"git worktree list --porcelain\"; }",
        ] {
            assert!(asked_in_rust(source, Refuses::Both).is_empty(), "{source}");
        }
    }

    #[test]
    fn the_one_place_tests_and_scripts_that_start_wf_may_ask_and_no_other_file() {
        let place = "git rev-parse --path-format=absolute --git-dir\n";
        let list = "git worktree list --porcelain -z\n";
        let rust = "const A: &str = \"--path-format=absolute\";\n";
        let checkout = Checkout::on_main(&[
            ("crates/git-places/src/lib.rs", rust),
            ("crates/a/tests/a.rs", rust),
            ("crates/wf/src/install/start.sh", place),
        ]);
        check(checkout.root()).unwrap();
        for (path, text) in [
            ("crates/wf/src/install/start.sh", list),
            ("crates/wf/src/install/start.rs", rust),
            ("crates/a/src/lib.rs", rust),
            ("crates/a/src/a.sh", place),
            ("xtask/src/a.rs", rust),
        ] {
            let checkout = Checkout::on_main(&[(path, text)]);
            assert_eq!(
                check(checkout.root()).unwrap_err().to_string(),
                format!("{path}:1: {MESSAGE}")
            );
        }
    }
}
