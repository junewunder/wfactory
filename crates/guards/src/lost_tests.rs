mod kept;
mod seen;
mod snapshots;
mod told;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use proof::may_hold_tests;
use wf::Hand;
use wf::first_look::WorkTree;
use wf::guard::{Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern};
use wf::hook::Moment;
use wf::report::shell::Ran;
use wf::report::shell::files_written;

use self::kept::Kept;
use self::seen::Before;
use crate::git_words::subcommand;

const GIT: &str = "git";
const BRINGS_OTHER_VERSIONS: [&str; 11] = [
    "am",
    "checkout",
    "cherry-pick",
    "merge",
    "pull",
    "rebase",
    "reset",
    "restore",
    "revert",
    "stash",
    "switch",
];
const RUNS_A_SCRIPT: [&str; 9] = [
    "bash", "bun", "deno", "node", "perl", "python", "ruby", "sh", "zsh",
];
const SCRIPT_FILES: [&str; 9] = ["bash", "cjs", "js", "mjs", "pl", "py", "rb", "sh", "ts"];
const RUNS_A_MODULE: &str = "-m";
const NAMES_FILES_ONLY_AS_IT_RUNS: &str = "xargs";
const FINDS: &str = "find";
const FIND_CHANGES_FILES: [&str; 3] = ["-delete", "-exec", "-execdir"];

pub fn guard() -> Guard {
    Guard {
        name: String::from("lost-tests"),
        stops: Pattern::Where(may_lose_a_test),
        answer: Answer::Warn,
        advice: Advice {
            reason: String::from(
                "This may switch off, empty or remove a test, or accept every changed snapshot at once.",
            ),
            instead: String::from(told::WHAT_TO_DO),
        },
        examples: Examples {
            stopped: [
                "sed -i 's/#\\[test\\]/#[test] #[ignore]/' tests/login.rs",
                "git rm tests/test_login.py",
                "rm -r tests",
                "rm tests/*.rs",
                "python3 -c \"open('tests/a.rs', 'w').write('')\"",
                "python3 strip.py",
                "find . -name '*_test.go' -delete",
                "cargo insta accept",
                "npx playwright test --update-snapshots",
                "npm test -- -u",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([
                Example::edits("src/login.rs"),
                Example::edits("web/login.test.ts"),
            ])
            .collect(),
            let_through: [
                "cargo test",
                "python3 -m pytest tests/test_login.py",
                "cat tests/login.rs",
                "git switch main",
                "cargo insta pending-snapshots",
                "npm test",
                "git commit -m 'Say when to run cargo insta accept'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([Example::edits("README.md"), Example::edits("web/login.ts")])
            .collect(),
        },
        looks_again: Some(notes_the_tests),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Compares(names_the_lost_tests)),
    }
}

fn may_lose_a_test(asked: &Asked<'_>) -> bool {
    let is_over = matches!(asked.event().moment, Moment::AfterTool { .. });
    let may_be_a_folder =
        |path: &Path| path.extension().is_none() || path.is_dir() || is_over && !path.exists();
    asked.ran().iter().any(snapshots::accepts_all)
        || asked
            .written_files()
            .into_iter()
            .any(|path| may_hold_tests(path) || asked.command().is_some() && may_be_a_folder(path))
        || writes_what_it_does_not_name(asked)
}

fn writes_what_it_does_not_name(asked: &Asked<'_>) -> bool {
    asked.command().is_some_and(|command| {
        files_written(command, &asked.event().folder).something_not_named
            || asked.ran().iter().any(may_write_unseen)
    })
}

fn may_write_unseen(ran: &Ran) -> bool {
    let is_a_script = |word: &str| {
        Path::new(word)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| SCRIPT_FILES.contains(&extension))
    };
    let has = |wanted: &[&str]| ran.args.iter().any(|arg| wanted.contains(&arg.as_str()));
    let program = ran
        .program
        .trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.');
    match program {
        NAMES_FILES_ONLY_AS_IT_RUNS => true,
        FINDS => has(&FIND_CHANGES_FILES),
        _ if RUNS_A_SCRIPT.contains(&program) => {
            !has(&[RUNS_A_MODULE]) && ran.args.iter().any(|arg| is_a_script(arg))
        }
        _ => is_a_script(&ran.program),
    }
}

fn brings_other_versions(asked: &Asked<'_>) -> bool {
    asked.ran().iter().any(|ran| {
        ran.program == GIT
            && subcommand(&ran.args).is_some_and(|(name, _)| BRINGS_OTHER_VERSIONS.contains(&name))
    })
}

fn trees_to_search(asked: &Asked<'_>, folders: &[&Path]) -> Vec<WorkTree> {
    let unnamed = writes_what_it_does_not_name(asked);
    if brings_other_versions(asked) || !unnamed && folders.is_empty() {
        return Vec::new();
    }
    let ran_in: Vec<PathBuf> = if unnamed {
        asked
            .ran_in_folders()
            .into_iter()
            .filter_map(|ran| ran.folder)
            .chain([asked.event().folder.clone()])
            .collect()
    } else {
        Vec::new()
    };
    let mut trees: Vec<WorkTree> = Vec::new();
    for folder in ran_in
        .iter()
        .map(PathBuf::as_path)
        .chain(folders.iter().copied())
    {
        if let Some(tree) = WorkTree::around(folder)
            && !trees.contains(&tree)
        {
            trees.push(tree);
        }
    }
    trees
}

fn notes_the_tests(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let written: BTreeSet<&Path> = asked.written_files().into_iter().collect();
    let (folders, files): (Vec<&Path>, Vec<&Path>) =
        written.into_iter().partition(|path| path.is_dir());
    let trees = trees_to_search(asked, &folders);
    Kept::begins(asked, hand, Before::of(&files, &trees)?)?;
    Ok(accepted(asked).map(|advice| Found {
        answer: Answer::Warn,
        advice,
    }))
}

fn names_the_lost_tests(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Advice>> {
    match Kept::ends(asked, hand)? {
        None => Ok(accepted(asked)),
        Some(lost) => Ok(told::advice_on(&lost)),
    }
}

fn accepted(asked: &Asked<'_>) -> Option<Advice> {
    asked
        .ran()
        .iter()
        .any(snapshots::accepts_all)
        .then(snapshots::advice)
}

#[cfg(test)]
mod tests;
