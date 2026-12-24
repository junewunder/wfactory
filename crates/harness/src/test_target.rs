use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use wf::JobTarget;

use crate::chosen_tests;

pub const TEST_JOB: &str = "test";

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    name: String,
    test: bool,
    src_path: PathBuf,
}

impl Target {
    fn flags(&self) -> Option<String> {
        if !self.test {
            return None;
        }
        self.kind.iter().find_map(|kind| match kind.as_str() {
            "lib" | "rlib" | "proc-macro" => Some(String::from("--lib")),
            "bin" | "test" => Some(format!("--{kind} {}", self.name)),
            _ => None,
        })
    }
}

pub fn job_target() -> JobTarget {
    JobTarget {
        job: String::from(TEST_JOB),
        description: String::from(
            "one Cargo target in this workspace, as -p PACKAGE --test NAME, -p PACKAGE --lib or -p PACKAGE --bin NAME",
        ),
        args,
    }
}

pub fn has_the_form_of_one(words: &[&str]) -> bool {
    matches!(words, ["-p", _, "--lib"] | ["-p", _, "--test" | "--bin", _])
}

fn args(root: &Path, target: &str) -> Result<Vec<String>, String> {
    choose(&workspace(root)?.packages, target)
}

pub fn with_their_files(
    root: &Path,
    targets: &[String],
) -> Result<Vec<chosen_tests::Target>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let workspace = workspace(root)?;
    targets
        .iter()
        .map(|target| {
            let words = choose(&workspace.packages, target)?;
            let flags = words.get(2..).unwrap_or_default().join(" ");
            let file = workspace
                .packages
                .iter()
                .filter(|package| words.get(1) == Some(&package.name))
                .flat_map(|package| &package.targets)
                .find(|offered| offered.flags().as_ref() == Some(&flags))
                .map(|offered| {
                    offered
                        .src_path
                        .strip_prefix(&workspace.workspace_root)
                        .unwrap_or(&offered.src_path)
                        .display()
                        .to_string()
                })
                .ok_or_else(|| format!("cargo metadata names no file of {target:?}"))?;
            Ok(chosen_tests::Target {
                target: words.join(" "),
                file,
            })
        })
        .collect()
}

fn workspace(root: &Path) -> Result<Workspace, String> {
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

fn choose(packages: &[Package], target: &str) -> Result<Vec<String>, String> {
    let words: Vec<String> = target.split_whitespace().map(String::from).collect();
    let package = match words.as_slice() {
        [flag, name, ..] if flag == "-p" => packages.iter().find(|package| package.name == *name),
        _ => None,
    };
    let Some(package) = package else {
        let names: Vec<&str> = packages.iter().map(|one| one.name.as_str()).collect();
        return Err(format!(
            "{target:?} names no package: start it with -p and one of {}",
            names.join(", ")
        ));
    };
    let offered: Vec<String> = package.targets.iter().filter_map(Target::flags).collect();
    let flags = words.get(2..).unwrap_or_default().join(" ");
    if offered.contains(&flags) {
        return Ok(words);
    }
    Err(format!(
        "{target:?} is not one test target of {name}: pass -p {name} with one of {}",
        offered.join(", "),
        name = package.name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn a_session_may_name_every_test_target_of_the_workspace() -> Result<(), String> {
        let packages = workspace(here())?.packages;
        let mut files = 0;
        for package in &packages {
            for flags in package.targets.iter().filter_map(Target::flags) {
                let target = format!("-p {} {flags}", package.name);
                assert_eq!(choose(&packages, &target)?.join(" "), target);
                let words: Vec<&str> = target.split(' ').collect();
                assert!(has_the_form_of_one(&words), "{target}");
                files += usize::from(flags.starts_with("--test "));
            }
        }
        assert!(files > 9, "found only {files} test files");
        for target in [
            "-p lane --test check_runs",
            "-p lane --lib",
            "-p toy --bin toy",
            "-p toy --test toy",
            "-p  lane   --lib ",
        ] {
            assert!(choose(&packages, target).is_ok(), "{target}");
        }
        Ok(())
    }

    #[test]
    fn nothing_wider_than_one_target_is_taken_and_the_refusal_names_what_is() -> Result<(), String>
    {
        let packages = workspace(here())?.packages;
        for (target, named) in [
            ("", "-p and one of "),
            ("--workspace", "wfactory"),
            ("-p nope --lib", "wfactory"),
            ("-p", "wfactory"),
            ("-p lane", "--test check_runs"),
            ("-p lane --test nope", "--test check_runs"),
            ("-p lane --lib --workspace", "--test check_runs"),
            (
                "-p lane --test check_runs -- --ignored",
                "--test check_runs",
            ),
            ("-p xtask --lib", "--bin xtask"),
        ] {
            let why = choose(&packages, target).err().unwrap_or_default();
            assert!(why.contains(named), "{target:?} gives {why:?}");
        }
        Ok(())
    }

    #[test]
    fn a_test_file_the_session_has_just_written_can_be_named() -> wf::anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::create_dir_all(root.join("tests"))?;
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"small\"\nedition = \"2024\"\n",
        )?;
        std::fs::write(root.join("src/lib.rs"), "")?;
        let target = "-p small --test new";
        assert!(args(root, target).is_err());
        std::fs::write(root.join("tests/new.rs"), "")?;
        assert_eq!(
            args(root, target),
            Ok(target.split(' ').map(String::from).collect())
        );
        Ok(())
    }
}
