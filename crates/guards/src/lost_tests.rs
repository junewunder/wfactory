mod kept;
mod launchers;
mod other_versions;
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
use wf::report::shell::git::GitWords;
use wf::report::shell::{Ran, RanIn, files_written};

use self::kept::Kept;
use self::launchers::launched_by;
use self::seen::Before;
use crate::git_words::subcommand;

const GIT: &str = "git";
const CLEAN: &str = "clean";
const PYTHON: &str = "python";
const PYTHON_FLAGS_ALONE: [char; 13] = [
    'b', 'B', 'd', 'E', 'i', 'I', 'O', 'P', 'q', 's', 'S', 'u', 'v',
];
const RUNS_A_SCRIPT: [&str; 11] = [
    "bash", "bun", "deno", "node", "perl", PYTHON, "ruby", "sh", "ts-node", "tsx", "zsh",
];
const SCRIPT_FILES: [&str; 11] = [
    "bash", "cjs", "cts", "js", "mjs", "mts", "pl", "py", "rb", "sh", "ts",
];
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
                "python3 codemod.py -m skip tests",
                "uv run python strip.py",
                "uv run --with libcst strip.py",
                "uv run python -c \"open('tests/a.rs', 'w').write('')\"",
                "poetry run python strip.py",
                "npx tsx strip.ts",
                "pnpm --filter web exec tsx strip.ts",
                "unlink tests/a.rs",
                "truncate -s 0 tests/a.rs",
                "git clean -fd tests",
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
                "uv run pytest tests/test_login.py",
                "uv run -m pytest tests/test_login.py",
                "uv run python -m pytest tests/test_login.py",
                "npx vitest run web/login.test.ts",
                "git clean -nd tests",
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
        at_git: None,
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
    asked.command_and_scripts().is_some_and(|text| {
        files_written(&text, &asked.event().folder).something_not_named
            || asked.ran_in_folders().iter().any(may_write_unseen)
    })
}

fn may_write_unseen(found: &RanIn) -> bool {
    let ran = &found.ran;
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    let has = |wanted: &[&str]| args.iter().any(|arg| wanted.contains(arg));
    match ran.program.as_str() {
        NAMES_FILES_ONLY_AS_IT_RUNS => true,
        FINDS => has(&FIND_CHANGES_FILES),
        GIT => subcommand(&ran.args).is_some_and(|(name, args)| name == CLEAN && !only_shows(args)),
        program => {
            !found.shell_script_is_read_whole
                && runs_a_script(program, &args, GivenCode::IsReadElsewhere)
                || launched_by(program, &args)
                    .and_then(<[&str]>::split_first)
                    .is_some_and(|(launched, args)| {
                        runs_a_script(launched, args, GivenCode::MayWrite)
                    })
        }
    }
}

fn only_shows(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg == "--dry-run"
            || arg.strip_prefix('-').is_some_and(|letters| {
                !letters.starts_with('-')
                    && letters
                        .split('e')
                        .next()
                        .is_some_and(|flags| flags.contains('n'))
            })
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GivenCode {
    IsReadElsewhere,
    MayWrite,
}

fn runs_a_script(program: &str, args: &[&str], code: GivenCode) -> bool {
    if is_a_script(program) {
        return true;
    }
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
        .trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.');
    if !RUNS_A_SCRIPT.contains(&name) {
        return false;
    }
    let may_write = code == GivenCode::MayWrite;
    let first = args.iter().find_map(|arg| {
        if name == PYTHON && names_a_module(arg) {
            Some(false)
        } else if is_a_script(arg) || may_write && gives_code(arg) {
            Some(true)
        } else {
            None
        }
    });
    first.unwrap_or(may_write && args.is_empty())
}

fn is_a_script(word: &str) -> bool {
    Path::new(word)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| SCRIPT_FILES.contains(&extension))
}

fn names_a_module(arg: &str) -> bool {
    arg.strip_prefix('-').is_some_and(|letters| {
        letters
            .trim_start_matches(PYTHON_FLAGS_ALONE)
            .starts_with('m')
    })
}

fn gives_code(arg: &str) -> bool {
    arg.strip_prefix('-').is_some_and(|letters| {
        letters.is_empty() || !letters.starts_with('-') && letters.ends_with(['c', 'e'])
    })
}

fn trees_to_search(asked: &Asked<'_>, folders: &[&Path]) -> Vec<WorkTree> {
    let ran_in: Vec<PathBuf> = if writes_what_it_does_not_name(asked) {
        asked
            .ran_in_folders()
            .into_iter()
            .filter_map(|RanIn { ran, folder, .. }| Some(where_it_acts(&ran, folder?)))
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

fn where_it_acts(ran: &Ran, folder: PathBuf) -> PathBuf {
    if ran.program != GIT {
        return folder;
    }
    let before = GitWords::of(&ran.args).before;
    before
        .windows(2)
        .filter(|pair| pair[0] == "-C")
        .fold(folder, |folder, pair| folder.join(&pair[1]))
}

fn notes_the_tests(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let written: BTreeSet<&Path> = asked.written_files().into_iter().collect();
    let (folders, files): (Vec<&Path>, Vec<&Path>) =
        written.into_iter().partition(|path| path.is_dir());
    let before = if asked.ran().iter().any(other_versions::are_brought_by) {
        let changed: Vec<&Path> = asked
            .changed_files()
            .into_iter()
            .map(|changed| changed.file)
            .collect();
        let removed: Vec<&Path> = folders
            .into_iter()
            .filter(|folder| !changed.contains(folder))
            .collect();
        Before::of_files_and_folders(&files, &removed)?
    } else {
        Before::of_files_and_trees(&files, &trees_to_search(asked, &folders))?
    };
    Kept::begins(asked, hand, before)?;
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
