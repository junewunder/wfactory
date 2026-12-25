use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use clap::Parser;
use jiff::Timestamp;

use super::build::{self, Workspace};
use super::managers::Managers;
use super::pool::{self, Docs, Ended, Ran, Shape};
use super::rerun;
use super::services::{Numbers, TOO_MANY};
use super::silence::ManagerWasSilent;

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask named-tests",
    about = "Run only these tests and files, named as a failed check lists them",
    after_help = "The stack lander runs this on the parts of a group whose check failed, to find the change that breaks a test or makes a file start too many services. A test this checkout does not have cannot fail in it, so it is left out and the output says so. A test that fails and then passes alone counts as passed, as in cargo xtask check. A file refused for its services runs whole, and once more alone if it starts too many again.\n\nExample: cargo xtask named-tests 'crates/lane/tests/check_runs.rs: a_test_by_its_whole_name' 'crates/wf/tests/jobs.rs: starts too many services'"
)]
struct Asked {
    #[arg(
        required = true,
        value_name = "FILE: NAME",
        help = "A test as the check lists it after `failed test: `, or `FILE: starts too many services` for a file it refused for that"
    )]
    tests: Vec<String>,
}

pub fn run(root: &Path) -> anyhow::Result<()> {
    let asked = Asked::parse_from(std::env::args_os().skip(1));
    let cores = std::thread::available_parallelism()?.get();
    let shape = Shape {
        at_once: 1,
        threads: cores,
        limit: pool::LONGER_THAN_ANY_TEST_PROGRAM,
    };
    run_them(
        root,
        &asked.tests,
        &shape,
        &Shape::of(cores),
        super::now(),
        Managers::here,
        &mut |text| print!("{text}"),
    )
}

pub fn run_them(
    root: &Path,
    tests: &[String],
    shape: &Shape,
    shape_of_the_check: &Shape,
    now: Timestamp,
    managers: impl FnOnce() -> Managers,
    say: &mut dyn FnMut(&str),
) -> anyhow::Result<()> {
    let say = &mut |text: &str| say(&super::set_apart_from_the_list(text));
    let workspace = Workspace::of(root)?;
    let root = &workspace.root;
    let numbers = Numbers::of(root)?;
    let mut names_in: BTreeMap<PathBuf, Vec<&str>> = BTreeMap::new();
    for test in tests {
        let (file, name) = test.split_once(": ").with_context(|| {
            format!("{test:?} names no test: write FILE: NAME, as the check lists it")
        })?;
        names_in.entry(root.join(file)).or_default().push(name);
    }
    let mut targets: BTreeSet<&[String]> = BTreeSet::new();
    for file in names_in.keys() {
        match workspace.tests.get(file) {
            Some(target) => {
                targets.insert(target);
            }
            None => say(&format!(
                "no test file {} here, so nothing of it runs\n",
                file.strip_prefix(root).unwrap_or(file).display()
            )),
        }
    }
    if targets.is_empty() {
        return Ok(());
    }
    let with_the_features_of_the_check = String::from("--workspace");
    let which: Vec<String> = std::iter::once(with_the_features_of_the_check)
        .chain(targets.into_iter().flatten().cloned())
        .collect();
    let mut built =
        build::executables(root, &which).map_err(|error| anyhow!("tests: {error:#}"))?;
    built.sort_by(|one, next| one.source.cmp(&next.source));
    let programs = built
        .iter()
        .filter_map(|program| Some((program, names_in.get(&program.source)?)));
    let managers = managers();
    let mut ran: Vec<Ran<'_>> = programs
        .map(|(program, names)| {
            if names.contains(&TOO_MANY) {
                return pool::run(program, shape_of_the_check, &managers, &[]);
            }
            let args: Vec<&str> = std::iter::once("--exact")
                .chain(names.iter().copied())
                .collect();
            pool::run(program, shape, &managers, &args)
        })
        .collect();
    for passed in ran.iter().filter(|ran| ran.ended == Ended::Passed) {
        say(&super::in_full(passed));
    }
    let failed = ran.iter().filter(|ran| ran.ended != Ended::Passed);
    if let Err(error) = super::forget_passes_of(root, &workspace.target_folder, failed, now) {
        say(&format!(
            "the earlier passes of what failed could not be removed: {error}\n"
        ));
    }
    let docs = Docs {
        passed: true,
        output: String::new(),
    };
    let failed_again =
        rerun::forgive_what_passes_alone(&mut ran, docs.passed, shape, &managers, say);
    let counted: Vec<Ran<'_>> = ran
        .extract_if(.., |ran| {
            names_in
                .get(&ran.executable.source)
                .is_some_and(|names| names.contains(&TOO_MANY))
        })
        .collect();
    let refused = numbers.refused(
        root,
        &counted,
        |program| pool::run(program, shape_of_the_check, &managers, &[]),
        say,
    );
    ran.extend(counted);
    super::judge(root, &ran, &docs, &failed_again, refused, &[], say).map_err(|error| {
        if error.is::<ManagerWasSilent>() {
            error
        } else {
            anyhow!("tests: {error:#}")
        }
    })
}
