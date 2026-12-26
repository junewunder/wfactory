use super::Known;
use crate::arguments::Arguments;
use crate::followed::Followed;
use crate::paths;
use crate::sources::{Contents, Declared, Place, pyproject, toml_table};

const TESTS: &str = "tests";
const RUN_THE_TESTS: &[&str] = &["pytest", "py.test", "unittest"];
const PICK_SOME_TESTS: &[&str] = &["-k", "--collect-only", "--co"];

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
    let picks_some = rest
        .iter()
        .any(|word| PICK_SOME_TESTS.contains(&word.as_str()));
    if picks_some || !RUN_THE_TESTS.contains(&paths::file_name(program)) {
        return false;
    }
    let is_at_or_above_them = |folder: &str| paths::upward(tests).any(|at| at == folder);
    let below = format!("{tests}/");
    let mut names_another = false;
    let mut names_them = false;
    for given in Arguments::of("pytest", rest).positionals {
        let path = given.word.split("::").next().unwrap_or(given.word);
        let Some(path) = paths::joined(directory, path) else {
            continue;
        };
        if path.starts_with(&below) {
            return false;
        }
        let is_there = path == paths::TOP || place.files.holds(&path);
        if is_there && is_at_or_above_them(&path) {
            names_them = true;
        } else if is_there && !given.may_be_a_value() {
            names_another = true;
        }
    }
    names_them || (!names_another && is_at_or_above_them(directory))
}
