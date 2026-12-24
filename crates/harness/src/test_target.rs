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
    manifest_path: Option<PathBuf>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    name: String,
    test: bool,
    src_path: PathBuf,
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

pub fn has_the_form_of_one(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    matches!(
        words.as_slice(),
        ["-p", _, "--lib"] | ["-p", _, "--test" | "--bin", _]
    )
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
    let words: Vec<&str> = target.split_whitespace().collect();
    let (package, rest) = match words.as_slice() {
        ["-p", name, rest @ ..] => (named(packages, target, name)?, rest),
        _ => return Err(names_no_package(packages, target)),
    };
    let name = &package.name;
    let offered: Vec<String> = package.targets.iter().filter_map(Target::flags).collect();
    if offered.contains(&rest.join(" ")) {
        return Ok(["-p", name]
            .iter()
            .chain(rest)
            .map(ToString::to_string)
            .collect());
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
            listed(several.iter().copied())
        )),
    }
}

fn names_no_package(packages: &[Package], target: &str) -> String {
    format!(
        "{target:?} names no package: start it with -p and one of {}",
        listed(packages)
    )
}

fn listed<'a>(packages: impl IntoIterator<Item = &'a Package>) -> String {
    packages
        .into_iter()
        .map(|package| package.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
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
                let words: Vec<String> = target.split(' ').map(String::from).collect();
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

    fn workspace_of(members: &[(&str, &str)]) -> wf::anyhow::Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        let folders: Vec<&str> = members.iter().map(|(folder, _)| *folder).collect();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            format!("[workspace]\nresolver = \"3\"\nmembers = {folders:?}\n"),
        )?;
        for (folder, name) in members {
            let folder = dir.path().join(folder);
            std::fs::create_dir_all(folder.join("src"))?;
            std::fs::write(
                folder.join("Cargo.toml"),
                format!("[package]\nname = {name:?}\nedition = \"2024\"\n"),
            )?;
            std::fs::write(folder.join("src/lib.rs"), "")?;
        }
        Ok(dir)
    }

    fn chosen(root: &Path, target: &str) -> Result<String, String> {
        args(root, target).map(|words| words.join(" "))
    }

    #[test]
    fn a_package_named_by_its_folder_is_started_by_its_own_name() -> Result<(), String> {
        assert_eq!(
            chosen(here(), "-p harness --test offered")?,
            "-p wfactory --test offered"
        );
        let why = chosen(here(), "-p harness --test nope")
            .err()
            .unwrap_or_default();
        assert!(why.contains("pass -p wfactory with one of"), "{why}");
        let checked = with_their_files(here(), &[String::from("-p harness --test offered")])?;
        assert_eq!(
            checked,
            [chosen_tests::Target {
                target: String::from("-p wfactory --test offered"),
                file: String::from("crates/harness/tests/offered.rs"),
            }]
        );
        Ok(())
    }

    #[test]
    fn the_name_of_a_package_goes_before_the_folder_of_another() -> wf::anyhow::Result<()> {
        let dir = workspace_of(&[("a", "b"), ("elsewhere", "a")])?;
        for (target, started) in [
            ("-p a --lib", "-p a --lib"),
            ("-p b --lib", "-p b --lib"),
            ("-p elsewhere --lib", "-p a --lib"),
        ] {
            assert_eq!(chosen(dir.path(), target).as_deref(), Ok(started));
        }
        Ok(())
    }

    #[test]
    fn a_folder_name_two_packages_share_is_refused_with_both_and_an_unknown_name_with_all()
    -> wf::anyhow::Result<()> {
        let dir = workspace_of(&[("one/same", "b"), ("two/same", "c"), ("d", "d")])?;
        let refused = |target| chosen(dir.path(), target).err().unwrap_or_default();
        let shared = refused("-p same --lib");
        assert!(shared.contains("a folder named same"), "{shared}");
        assert!(shared.ends_with("one of b, c"), "{shared}");
        let unknown = refused("-p nope --lib");
        assert!(
            unknown.ends_with("names no package: start it with -p and one of b, c, d"),
            "{unknown}"
        );
        Ok(())
    }

    #[test]
    fn a_listing_without_manifest_paths_still_finds_a_package_by_its_name() -> wf::anyhow::Result<()>
    {
        let listing = r#"{"workspace_root": "/w", "packages": [{"name": "greets", "targets": [
            {"kind": ["lib"], "name": "greets", "test": true, "src_path": "/w/src/lib.rs"}
        ]}]}"#;
        let packages = serde_json::from_str::<Workspace>(listing)?.packages;
        assert_eq!(
            choose(&packages, "-p greets --lib"),
            Ok(["-p", "greets", "--lib"].map(String::from).into())
        );
        let unknown = choose(&packages, "-p w --lib").err().unwrap_or_default();
        assert!(unknown.ends_with("one of greets"), "{unknown}");
        Ok(())
    }
}
