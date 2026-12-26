use super::Known;
use crate::arguments::{self, Arguments, Takes};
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
    let covers = |from: &str, packages: &[&str]| {
        let are_listed_as_it_runs = packages.last().is_some_and(|last| last.starts_with('$'));
        packages.iter().any(|package| reaches(from, package))
            || (are_listed_as_it_runs && from == module)
    };
    match paths::file_name(program) {
        "gotestsum" if subcommand == "test" => {
            let given = arguments::without_redirections(rest);
            let (own, passed_on) = arguments::leading(&given, Takes::by("gotestsum"));
            let to_go = Arguments::of("go", passed_on).words();
            let its_own = match own.value(&["--packages"]) {
                Some(listed) if listed.starts_with('$') => vec![listed],
                Some(named) => named.split_whitespace().collect(),
                None => Vec::new(),
            };
            let runs_its_default = passed_on.is_empty() && its_own.is_empty();
            (runs_its_default && directory == module)
                || covers(directory, &to_go)
                || covers(directory, &its_own)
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
            *first == subcommand && covers(&from, packages)
        }
        _ => false,
    }
}
