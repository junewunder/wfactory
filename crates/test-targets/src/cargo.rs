use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use wf::JobTarget;

pub const ONE_TARGET: &str = "one Cargo target in this workspace, as -p PACKAGE --test NAME, -p PACKAGE --lib or -p PACKAGE --bin NAME";
pub const STARTS_A_TARGET: &str = "-p";
const PICKS_A_TARGET: [&str; 3] = ["--lib", "--test", "--bin"];
const GOES_ON_TO_THE_NEXT_TARGET: &str = "--no-fail-fast";

#[derive(Deserialize)]
pub struct Workspace {
    pub packages: Vec<Package>,
    pub workspace_root: PathBuf,
}

#[derive(Deserialize)]
pub struct Package {
    pub name: String,
    manifest_path: Option<PathBuf>,
    pub targets: Vec<Target>,
}

#[derive(Deserialize)]
pub struct Target {
    kind: Vec<String>,
    name: String,
    test: bool,
    pub src_path: PathBuf,
}

impl Package {
    fn lies_in_a_folder_named(&self, name: &str) -> bool {
        self.manifest_path
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|folder| folder == name)
    }
}

impl Target {
    pub fn flags(&self) -> Option<String> {
        self.test.then(|| self.runs_under()).flatten()
    }

    fn runs_under(&self) -> Option<String> {
        self.kind.iter().find_map(|kind| match kind.as_str() {
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => {
                Some(String::from("--lib"))
            }
            "bin" | "test" => Some(format!("--{kind} {}", self.name)),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub package: String,
    pub flags: String,
}

impl fmt::Display for Chosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{STARTS_A_TARGET} {} {}", self.package, self.flags)
    }
}

pub fn job_target(job: &str) -> JobTarget {
    JobTarget {
        job: job.to_owned(),
        description: format!(
            "{ONE_TARGET}, or several of these one after another for one job to run"
        ),
        args,
    }
}

pub fn each_of<'w>(words: &[&'w str]) -> Vec<Vec<&'w str>> {
    words
        .chunk_by(|_, next| *next != STARTS_A_TARGET)
        .flat_map(|of_a_package| match of_a_package {
            [STARTS_A_TARGET, package, picked @ ..] if !picked.is_empty() => picked
                .chunk_by(|_, next| !PICKS_A_TARGET.contains(next))
                .map(|one| [&[STARTS_A_TARGET, *package], one].concat())
                .collect(),
            _ => vec![of_a_package.to_vec()],
        })
        .collect()
}

pub fn args(root: &Path, target: &str) -> Result<Vec<String>, String> {
    let packages = workspace(root)?.packages;
    Ok(cargo_args(&choose_together(&packages, target)?))
}

pub fn as_the_job_takes_them(root: &Path, target: &str) -> Result<String, String> {
    let packages = workspace(root)?.packages;
    Ok(one_after_another(&choose_together(&packages, target)?))
}

pub fn workspace(root: &Path) -> Result<Workspace, String> {
    let metadata = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|error| format!("cannot run cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(format!(
            "cargo metadata cannot list the test targets: {}",
            String::from_utf8_lossy(&metadata.stderr).trim()
        ));
    }
    serde_json::from_slice(&metadata.stdout)
        .map_err(|error| format!("cannot read what cargo metadata printed: {error}"))
}

pub fn choose_together(packages: &[Package], target: &str) -> Result<Vec<Chosen>, String> {
    let words: Vec<&str> = target.split_whitespace().collect();
    if words.is_empty() {
        return Err(names_no_package(packages, target));
    }
    let mut chosen: Vec<Chosen> = Vec::new();
    for one in each_of(&words) {
        let one = choose(packages, &one.join(" "))?;
        if !chosen.contains(&one) {
            chosen.push(one);
        }
    }
    let not_asked_for = also_run_by(packages, &chosen);
    if not_asked_for.is_empty() {
        return Ok(chosen);
    }
    let apart: Vec<String> = in_calls_that_run_no_more(packages, chosen)
        .iter()
        .map(|call| format!("{:?}", one_after_another(call)))
        .collect();
    Err(format!(
        "one cargo test of {target:?} also runs {}, because Cargo takes --lib, --test and --bin for every package named: start these apart, each once the one before has ended: {}",
        listed(&not_asked_for, ", "),
        apart.join(", ")
    ))
}

fn also_run_by(packages: &[Package], chosen: &[Chosen]) -> Vec<Chosen> {
    packages
        .iter()
        .filter(|package| chosen.iter().any(|one| one.package == package.name))
        .flat_map(|package| {
            let flags = package.targets.iter().filter_map(Target::runs_under);
            flags.map(|flags| Chosen {
                package: package.name.clone(),
                flags,
            })
        })
        .filter(|run| chosen.iter().any(|one| one.flags == run.flags) && !chosen.contains(run))
        .collect()
}

fn in_calls_that_run_no_more(packages: &[Package], chosen: Vec<Chosen>) -> Vec<Vec<Chosen>> {
    let mut calls: Vec<Vec<Chosen>> = Vec::new();
    for one in chosen {
        let with_it = |call: &Vec<Chosen>| [call.as_slice(), std::slice::from_ref(&one)].concat();
        match calls
            .iter_mut()
            .find(|call| also_run_by(packages, &with_it(call)).is_empty())
        {
            Some(call) => call.push(one),
            None => calls.push(vec![one]),
        }
    }
    calls
}

pub fn cargo_args(chosen: &[Chosen]) -> Vec<String> {
    let mut packages: Vec<&str> = Vec::new();
    let mut flags: Vec<&str> = Vec::new();
    for one in chosen {
        if !packages.contains(&one.package.as_str()) {
            packages.push(&one.package);
        }
        if !flags.contains(&one.flags.as_str()) {
            flags.push(&one.flags);
        }
    }
    let goes_on = (chosen.len() > 1).then_some(GOES_ON_TO_THE_NEXT_TARGET);
    goes_on
        .into_iter()
        .chain(
            packages
                .into_iter()
                .flat_map(|package| [STARTS_A_TARGET, package]),
        )
        .chain(flags.into_iter().flat_map(str::split_whitespace))
        .map(String::from)
        .collect()
}

fn one_after_another(chosen: &[Chosen]) -> String {
    listed(chosen, " ")
}

pub fn choose(packages: &[Package], target: &str) -> Result<Chosen, String> {
    let words: Vec<&str> = target.split_whitespace().collect();
    let (package, rest) = match words.as_slice() {
        [STARTS_A_TARGET, name, rest @ ..] => (named(packages, target, name)?, rest),
        _ => return Err(names_no_package(packages, target)),
    };
    let name = &package.name;
    let offered: Vec<String> = package.targets.iter().filter_map(Target::flags).collect();
    let flags = rest.join(" ");
    if offered.contains(&flags) {
        return Ok(Chosen {
            package: name.clone(),
            flags,
        });
    }
    Err(format!(
        "{target:?} is not one test target of {name}: pass -p {name} with one of {}",
        offered.join(", ")
    ))
}

fn named<'a>(packages: &'a [Package], target: &str, name: &str) -> Result<&'a Package, String> {
    if let Some(package) = packages.iter().find(|package| package.name == name) {
        return Ok(package);
    }
    let in_such_a_folder: Vec<&Package> = packages
        .iter()
        .filter(|package| package.lies_in_a_folder_named(name))
        .collect();
    match in_such_a_folder.as_slice() {
        [] => Err(names_no_package(packages, target)),
        [package] => Ok(package),
        several => Err(format!(
            "{target:?} names no package, and more than one lies in a folder named {name}: start it with -p and one of {}",
            names(several.iter().copied())
        )),
    }
}

fn names_no_package(packages: &[Package], target: &str) -> String {
    format!(
        "{target:?} names no package: start it with -p and one of {}",
        names(packages)
    )
}

fn listed(chosen: &[Chosen], between: &str) -> String {
    chosen
        .iter()
        .map(Chosen::to_string)
        .collect::<Vec<_>>()
        .join(between)
}

fn names<'a>(packages: impl IntoIterator<Item = &'a Package>) -> String {
    packages
        .into_iter()
        .map(|package| package.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}
