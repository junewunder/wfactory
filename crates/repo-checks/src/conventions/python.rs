use super::Known;
use crate::arguments::{Arguments, Positional};
use crate::followed::Followed;
use crate::paths;
use crate::sources::{Contents, Declared, Place, pyproject, toml_table};

const TESTS: &str = "tests";
const PYTEST_PICKS_SOME: &[&str] = &[
    "-k",
    "-m",
    "--collect-only",
    "--co",
    "--deselect",
    "--last-failed",
    "--lf",
];
const PYTEST_SWITCHES: &[&str] = &[
    "--cov-append",
    "--cov-branch",
    "--disable-warnings",
    "--exitfirst",
    "--failed-first",
    "--ff",
    "--pdb",
    "--quiet",
    "--showlocals",
    "--strict-config",
    "--strict-markers",
    "--verbose",
];

pub fn read(place: &Place<'_>, text: &str, known: &Known<'_>) -> Result<Contents, String> {
    toml_table(text)?;
    let tests = paths::inside(place.directory, TESTS);
    let below = format!("{tests}/");
    let has_tests = place
        .files
        .names()
        .any(|file| file.starts_with(&below) && file.ends_with(".py"));
    let are_run = || {
        known
            .already_run
            .iter()
            .any(|ran| runs_all_of(ran, &tests, place))
    };
    if !has_tests || are_run() {
        return Ok(Contents::default());
    }
    Ok(Contents {
        declared: vec![Declared::usual(
            String::from("pytest"),
            pyproject::run_by(place),
        )],
        ..Contents::default()
    })
}

fn runs_all_of(ran: &Followed, tests: &str, place: &Place<'_>) -> bool {
    let (Some((program, rest)), Some(directory)) = (ran.words.split_first(), &ran.directory) else {
        return false;
    };
    match paths::file_name(program) {
        "pytest" | "py.test" => pytest_runs_all_of(rest, directory, tests, place),
        "unittest" => unittest_runs_all_of(rest, directory, tests),
        _ => false,
    }
}

fn is_at_or_above(folder: &str, tests: &str) -> bool {
    paths::upward(tests).any(|at| at == folder)
}

fn may_be_a_value(given: &Positional<'_>) -> bool {
    given
        .after_the_option
        .is_some_and(|option| option.starts_with("--") && !PYTEST_SWITCHES.contains(&option))
}

fn pytest_runs_all_of(rest: &[String], directory: &str, tests: &str, place: &Place<'_>) -> bool {
    let given = Arguments::of("pytest", rest);
    if given.options.has(PYTEST_PICKS_SOME) {
        return false;
    }
    let below = format!("{tests}/");
    let mut names_another = false;
    let mut names_them = false;
    for given in &given.positionals {
        let path = given.word.split("::").next().unwrap_or(given.word);
        let Some(path) = paths::joined(directory, path) else {
            continue;
        };
        if path.starts_with(&below) {
            return false;
        }
        let is_there = path == paths::TOP || place.files.holds(&path);
        if is_there && is_at_or_above(&path, tests) {
            names_them = true;
        } else if is_there && !may_be_a_value(given) {
            names_another = true;
        }
    }
    names_them || (!names_another && is_at_or_above(directory, tests))
}

fn unittest_runs_all_of(rest: &[String], directory: &str, tests: &str) -> bool {
    let given = Arguments::of("unittest", rest);
    let named = given.words();
    let names_some = named.first().is_some_and(|first| *first != "discover");
    let pattern = given.options.value(&["-p", "--pattern"]);
    let matches_one_file = pattern
        .or(named.get(2).copied())
        .is_some_and(|pattern| !pattern.contains('*'));
    if names_some || matches_one_file || given.options.has(&["-k"]) {
        return false;
    }
    let start = given
        .options
        .value(&["-s", "--start-directory"])
        .or(named.get(1).copied());
    let from = start.and_then(|start| paths::joined(directory, start));
    is_at_or_above(from.as_deref().unwrap_or(directory), tests)
}
