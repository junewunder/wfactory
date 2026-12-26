use super::Known;
use crate::arguments::Arguments;
use crate::followed::Followed;
use crate::paths;
use crate::sources::{Contents, Declared, Place};

pub const MODULE: &str = "go.mod";
const HOLDS_NO_MODULE_OF_ITS_OWN: &[&str] = &["testdata", "vendor"];
const EVERY_PACKAGE_BELOW: &str = "...";
const PICK_SOME_TESTS: &[&str] = &["-run", "-skip", "-list"];

pub fn read(place: &Place<'_>, _: &str, known: &Known<'_>) -> Result<Contents, String> {
    let is_another_ones = place
        .directory
        .split('/')
        .any(|folder| HOLDS_NO_MODULE_OF_ITS_OWN.contains(&folder));
    if is_another_ones {
        return Ok(Contents::default());
    }
    let is_run = |subcommand: &str| {
        known
            .already_run
            .iter()
            .any(|ran| runs_on_the_whole_module(ran, subcommand, place.directory))
    };
    Ok(Contents {
        declared: ["vet", "test"]
            .into_iter()
            .filter(|subcommand| !is_run(subcommand))
            .map(|subcommand| Declared::usual(format!("go {subcommand} ./..."), ""))
            .collect(),
        ..Contents::default()
    })
}

fn runs_on_the_whole_module(ran: &Followed, subcommand: &str, module: &str) -> bool {
    let (Some((program, rest)), Some(directory)) = (ran.words.split_first(), &ran.directory) else {
        return false;
    };
    let picks_some = rest.iter().any(|word| {
        let flag = word.split('=').next().unwrap_or(word);
        PICK_SOME_TESTS.contains(&flag)
    });
    if picks_some {
        return false;
    }
    let reaches = |from: &str, package: &str| {
        package
            .strip_suffix(EVERY_PACKAGE_BELOW)
            .and_then(|folder| paths::joined(from, folder))
            .is_some_and(|folder| folder == module)
    };
    match paths::file_name(program) {
        "gotestsum" if subcommand == "test" => {
            let mut packages = rest
                .iter()
                .filter(|word| word.ends_with(EVERY_PACKAGE_BELOW))
                .peekable();
            if packages.peek().is_none() {
                return directory == module;
            }
            packages.any(|package| reaches(directory, package))
        }
        "go" => {
            let given = Arguments::of("go", rest);
            let Some(from) =
                paths::joined(directory, given.options.value(&["-C"]).unwrap_or_default())
            else {
                return false;
            };
            let named = given.words();
            let Some((first, packages)) = named.split_first() else {
                return false;
            };
            let are_listed_as_it_runs = packages.last().is_some_and(|last| last.starts_with('$'));
            *first == subcommand
                && (packages.iter().any(|package| reaches(&from, package))
                    || (are_listed_as_it_runs && from == module))
        }
        _ => false,
    }
}
