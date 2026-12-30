use std::path::Path;

use anyhow::bail;

use crate::files;
use crate::program_lint::is_test_file;
use crate::test_items::{Word, regions, words};

const ABSOLUTE: &str = "--path-format";
const LISTS: &str = "worktree list";
const BEGINS_A_LIST: &str = "worktree";
const HAND_OVER: [&str; 2] = ["arg", "args"];
const OPTIONS_OF_A_LIST: [&str; 2] = ["-z", "--porcelain"];
const ASK_IN_ONE_PLACE: [&str; 2] = ["crates/git-places/", "xtask/src/git_places_lint.rs"];
const WRITTEN_BY_MCP_INSTALL: [&str; 2] = ["crates/harness/hook.sh", "crates/harness/mcp.sh"];

pub const MESSAGE: &str = "git is asked here for a path or for its work trees with an option that an older git may lack: ask with git_places::absolute, or with git_places::LISTS_TREES and read the answer with git_places::listed_trees, so that one place knows which git wf needs. A script that wf writes says @REV_PARSE_ABSOLUTE@ in place of rev-parse and the option, and git_places::filled_in fills it in";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    Both,
    TheList,
}

impl Refuses {
    fn at(relative: &Path) -> Option<Refuses> {
        let is_below = |places: &[&str]| places.iter().any(|place| relative.starts_with(place));
        if is_test_file(relative) || is_below(&ASK_IN_ONE_PLACE) {
            None
        } else if is_below(&WRITTEN_BY_MCP_INSTALL) {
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
    (0..words.len())
        .filter(|at| words[*at].text.contains('"'))
        .filter(|at| !tests.iter().any(|region| words[*at].starts_in(region)))
        .filter(|at| {
            let said = if literal(&words[*at]) == Some(BEGINS_A_LIST) {
                handed_over_from(&words[*at..]).join(" ")
            } else {
                words[*at].text.to_owned()
            };
            refuses.refuses(&said)
        })
        .map(|at| words[at].line_in(source))
        .collect()
}

fn literal<'source>(word: &Word<'source>) -> Option<&'source str> {
    word.text.strip_prefix('"')?.strip_suffix('"')
}

fn handed_over_from<'source>(words: &[Word<'source>]) -> Vec<&'source str> {
    let text = |at: usize| words.get(at).map_or("", |word| word.text);
    let mut said = Vec::new();
    let mut at = 0;
    loop {
        let ends = end_of_group(words, at);
        said.extend(words[at..ends].iter().filter_map(literal));
        at = ends;
        while [")", "]", "?"].contains(&text(at)) || text(at) == "," && text(at + 1) == ")" {
            at += 1;
        }
        while text(at) == "." && text(at + 2) == "(" && !HAND_OVER.contains(&text(at + 1)) {
            at = end_of_group(words, at + 3) + 1;
        }
        if text(at) != "." || text(at + 2) != "(" {
            return said;
        }
        at += 3;
    }
}

fn end_of_group(words: &[Word], from: usize) -> usize {
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(from) {
        match word.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" if depth == 0 => return at,
            ")" | "]" | "}" => depth -= 1,
            ";" | "=" if depth == 0 => return at,
            _ => {}
        }
    }
    words.len()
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
            "Command::new(\"git\").arg(\"worktree\").args([\"list\", \"--porcelain\", \"-z\"]);",
            "Command::new(\"git\").args([\"worktree\", \"list\"]).arg(\"--porcelain\");",
            "Command::new(\"git\").arg(\"worktree\").arg(\"list\").arg(\"-z\").output()?;",
            "git.args(&[\"worktree\", \"list\",],).current_dir(top(\"a\")).args(&[\"-z\"]);",
        ] {
            assert_eq!(asked_in_rust(source, Refuses::Both), [1], "{source}");
        }
    }

    #[test]
    fn the_message_names_the_blank_that_a_script_is_filled_in_at() {
        assert!(MESSAGE.contains(git_places::BLANK_IN_A_SCRIPT));
    }

    #[test]
    fn a_question_every_git_answers_the_same_way_is_not_found() {
        for source in [
            "git(&[\"rev-parse\", \"--show-toplevel\"]);",
            "git(&[\"worktree\", \"list\"]);",
            "git(&[\"worktree\", \"add\", \"-q\", path]);",
            "both(&[\"worktree\", \"list\"], &[\"ls-files\", \"-z\"]);",
            "sh(\"git worktree list; git ls-files\");",
            "git.arg(\"worktree\").arg(\"list\").output(); git.args([\"status\", \"--porcelain\"]);",
            "git.arg(\"worktree\").arg(\"list\").env(\"A\", \"-z\").output();",
            "match word { \"worktree\" => \"list\", \"-z\" => \"--porcelain\" }",
            "git(&[\"status\", \"--porcelain\", \"-z\"]);",
            "#[cfg(test)]\nmod tests { const A: &str = \"git worktree list --porcelain\"; }",
        ] {
            assert!(asked_in_rust(source, Refuses::Both).is_empty(), "{source}");
        }
    }

    #[test]
    fn the_one_place_tests_and_the_scripts_wf_wrote_may_ask_and_no_other_file() {
        let place = "git rev-parse --path-format=absolute --git-dir\n";
        let list = "git worktree list --porcelain -z\n";
        let rust = "const A: &str = \"--path-format=absolute\";\n";
        let checkout = Checkout::on_main(&[
            ("crates/git-places/src/lib.rs", rust),
            ("crates/a/tests/a.rs", rust),
            ("crates/harness/mcp.sh", place),
            (
                "crates/wf/src/install/start.sh",
                "git @REV_PARSE_ABSOLUTE@ --git-dir\n",
            ),
        ]);
        check(checkout.root()).unwrap();
        for (path, text) in [
            ("crates/wf/src/install/start.sh", place),
            ("crates/wf/src/install/start.sh", list),
            ("crates/harness/mcp.sh", list),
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
