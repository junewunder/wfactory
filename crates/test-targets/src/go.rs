use std::path::{Path, PathBuf};

use wf::JobTarget;

use crate::checkout::{Checkout, as_a_pattern, asked, nearest};

const TOP: &str = ".";
const MODULE_FILE: &str = "go.mod";
const EXAMPLE: &str = "Example";
const RUN_BY_NAME: [&str; 3] = ["Test", EXAMPLE, "Fuzz"];
const SETS_UP_THE_PACKAGE: &str = "TestMain";
const SETS_UP_WITH: [&str; 2] = [".M", "*M"];
const EXPECTS: [&str; 2] = ["output:", "unordered output:"];

pub fn go_test(job_without_flags: &str) -> JobTarget {
    JobTarget {
        job: job_without_flags.to_owned(),
        description: String::from(
            "one Go package by its folder from the top of the checkout, as ./internal/NAME, or one test in it, as ./internal/NAME::TestNAME or ./internal/NAME::TestNAME/SUBTEST. A SUBTEST that matches none still passes, so check in the output that it ran. The job must be go test with no flag of its own, because Go takes the -C that a module below the top needs only as the first flag: set the job's flags in GOFLAGS",
        ),
        args,
    }
}

fn args(root: &Path, target: &str) -> Result<Vec<String>, String> {
    let asked = asked(target)?;
    let checkout = Checkout::at(root)?;
    let package = package(&checkout, asked.path)?;
    let run = match asked.test {
        Some(test) => vec![String::from("-run"), one_test(&checkout, &package, test)?],
        None => Vec::new(),
    };
    let module = module_of(&checkout, &package);
    let in_module = Path::new(&package)
        .strip_prefix(module)
        .map_or_else(|_| package.clone(), |inside| inside.display().to_string());
    let from_its_module = match module.to_str() {
        Some("") | None => Vec::new(),
        Some(module) => vec![String::from("-C"), module.to_owned()],
    };
    Ok(from_its_module
        .into_iter()
        .chain(run)
        .chain([shown(&in_module)])
        .collect())
}

fn package(checkout: &Checkout, path: &str) -> Result<String, String> {
    let (why, near) = match checkout.within(path)? {
        Some(file) if checkout.is_file(&file) => (
            "is a file, and go test takes the folder of a package",
            folder_of(&file),
        ),
        Some(folder) => {
            if !test_files_in(checkout, &folder)?.is_empty() {
                return Ok(folder);
            }
            ("holds no _test.go file", folder)
        }
        None => (
            "does not exist, seen from the top of the checkout",
            path.trim_end_matches('/').to_owned(),
        ),
    };
    let mut packages: Vec<String> = checkout
        .files(is_a_test_file)?
        .iter()
        .map(|file| shown(&folder_of(file)))
        .collect();
    packages.sort();
    packages.dedup();
    Err(format!(
        "{path:?} {why}: {}",
        nearest(&shown(&near), &packages, "packages with tests")
    ))
}

fn one_test(checkout: &Checkout, package: &str, test: &str) -> Result<String, String> {
    let named = test.split('/').next().unwrap_or(test);
    let mut tests = Vec::new();
    for file in test_files_in(checkout, package)? {
        let source = std::fs::read_to_string(&file)
            .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
        tests.extend(tests_run_in(&source));
    }
    if !tests.iter().any(|declared| declared == named) {
        return Err(format!(
            "{} has no test named {named:?}: {}",
            shown(package),
            nearest(named, &tests, "tests")
        ));
    }
    let each: Vec<String> = test
        .split('/')
        .map(|name| format!("^{}$", as_a_pattern(name)))
        .collect();
    Ok(each.join("/"))
}

fn tests_run_in(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source.lines().collect();
    lines
        .iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let (name, takes) = line.strip_prefix("func ")?.split_once('(')?;
            let name = name.trim_end();
            let is_run = is_named_as_a_test(name)
                && !(name == SETS_UP_THE_PACKAGE && takes_the_whole_run(takes))
                && (!name.starts_with(EXAMPLE) || expects_output(&lines[at..]));
            is_run.then(|| name.to_owned())
        })
        .collect()
}

fn is_named_as_a_test(name: &str) -> bool {
    RUN_BY_NAME
        .iter()
        .filter_map(|start| name.strip_prefix(start))
        .any(|rest| !rest.starts_with(char::is_lowercase))
}

fn takes_the_whole_run(takes: &str) -> bool {
    takes.split(')').next().is_some_and(|takes| {
        SETS_UP_WITH
            .iter()
            .any(|kind| takes.trim_end().ends_with(kind))
    })
}

fn expects_output(from_its_first_line: &[&str]) -> bool {
    let is_on_one_line = from_its_first_line
        .first()
        .is_some_and(|line| line.trim_end().ends_with('}'));
    !is_on_one_line
        && from_its_first_line
            .iter()
            .skip(1)
            .take_while(|line| !line.starts_with('}'))
            .any(|line| {
                let said = line
                    .trim_start()
                    .trim_start_matches(['/', '*'])
                    .trim_start()
                    .to_lowercase();
                EXPECTS.iter().any(|expects| said.starts_with(expects))
            })
}

fn test_files_in(checkout: &Checkout, package: &str) -> Result<Vec<PathBuf>, String> {
    let folder = checkout.folder(package);
    let cannot = |error: std::io::Error| format!("cannot read {}: {error}", folder.display());
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&folder).map_err(cannot)? {
        let file = entry.map_err(cannot)?.path();
        if is_a_test_file(&file) && file.is_file() {
            files.push(file);
        }
    }
    files.sort();
    Ok(files)
}

fn is_a_test_file(file: &Path) -> bool {
    file.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with("_test.go") && !name.starts_with(['_', '.']))
}

fn module_of<'p>(checkout: &Checkout, package: &'p str) -> &'p Path {
    Path::new(package)
        .ancestors()
        .find(|folder| checkout.folder("").join(folder).join(MODULE_FILE).is_file())
        .unwrap_or(Path::new(""))
}

fn folder_of(file: &str) -> String {
    Path::new(file)
        .parent()
        .map(|folder| folder.display().to_string())
        .unwrap_or_default()
}

fn shown(folder: &str) -> String {
    match folder.trim_start_matches("./") {
        "" | TOP => String::from(TOP),
        folder => format!("./{folder}"),
    }
}
