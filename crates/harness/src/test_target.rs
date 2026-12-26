use std::path::Path;

use test_targets::cargo::{self, STARTS_A_TARGET, choose, each_of, workspace};
use wf::{CheckTarget, JobTarget};

use crate::chosen_tests;

pub use test_targets::cargo::{ONE_TARGET, as_the_job_takes_them};

pub const TEST_JOB: &str = "test";
const KEEPS_WHAT_PASSED: &str = include_str!("test_target/keeps_what_passed.sh");

pub fn job_target() -> JobTarget {
    cargo::job_target(TEST_JOB)
}

pub fn check_target() -> CheckTarget {
    CheckTarget {
        description: format!("{ONE_TARGET}, or several of these one after another"),
        args: |root, target| {
            let targets = as_the_job_takes_them(root, target)?;
            Ok(vec![String::from("--only"), targets])
        },
    }
}

pub fn keeps_what_passed() -> Vec<String> {
    ["sh", "-c", KEEPS_WHAT_PASSED.trim_end(), TEST_JOB]
        .map(String::from)
        .into()
}

pub fn has_the_form_of_targets(words: &[String]) -> bool {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    !words.is_empty()
        && each_of(&words).iter().all(|one| {
            matches!(
                one.as_slice(),
                [STARTS_A_TARGET, _, "--lib"] | [STARTS_A_TARGET, _, "--test" | "--bin", _]
            )
        })
}

pub fn offered_by(root: &Path) -> Result<impl Fn(&str) -> bool + use<>, String> {
    let packages = workspace(root)?.packages;
    Ok(move |target: &str| choose(&packages, target).is_ok())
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
            let chosen = choose(&workspace.packages, target)?;
            let file = workspace
                .packages
                .iter()
                .filter(|package| package.name == chosen.package)
                .flat_map(|package| &package.targets)
                .find(|offered| offered.flags().as_ref() == Some(&chosen.flags))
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
                target: chosen.to_string(),
                file,
            })
        })
        .collect()
}

pub fn of_files(root: &Path, files: &[String]) -> Result<Vec<String>, String> {
    let workspace = workspace(root)?;
    let mut targets = files
        .iter()
        .map(|file| {
            let source = workspace.workspace_root.join(file);
            workspace
                .packages
                .iter()
                .find_map(|package| {
                    let target = package.targets.iter().find(|one| one.src_path == source)?;
                    Some(format!(
                        "{STARTS_A_TARGET} {} {}",
                        package.name,
                        target.flags()?
                    ))
                })
                .ok_or_else(|| format!("no test target of this workspace is {file}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    targets.sort();
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use test_targets::cargo::{Target, Workspace, args, cargo_args, choose_together};

    use super::*;

    fn here() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn the_check_takes_a_test_target_as_one_word_and_refuses_what_is_none() -> Result<(), String> {
        let args = check_target().args;
        assert_eq!(
            args(here(), "-p lane --lib --test check_runs")?,
            ["--only", "-p lane --lib -p lane --test check_runs"]
        );
        let why = args(here(), "-p lane --test no_such_file").unwrap_err();
        assert!(why.contains("is not one test target of lane"), "{why}");
        Ok(())
    }

    #[test]
    fn a_session_may_name_every_test_target_of_the_workspace() -> Result<(), String> {
        let packages = workspace(here())?.packages;
        let mut files = 0;
        for package in &packages {
            for flags in package.targets.iter().filter_map(Target::flags) {
                let target = format!("-p {} {flags}", package.name);
                assert_eq!(
                    cargo_args(&choose_together(&packages, &target)?).join(" "),
                    target
                );
                let words: Vec<String> = target.split(' ').map(String::from).collect();
                assert!(has_the_form_of_targets(&words), "{target}");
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
            assert!(choose_together(&packages, target).is_ok(), "{target}");
        }
        Ok(())
    }

    #[test]
    fn nothing_wider_than_whole_targets_is_taken_and_the_refusal_names_what_is()
    -> Result<(), String> {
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
            let why = choose_together(&packages, target).err().unwrap_or_default();
            assert!(why.contains(named), "{target:?} gives {why:?}");
        }
        Ok(())
    }

    fn started_in(tree: &Path, target: &str) -> wf::anyhow::Result<String> {
        let cargo = tree.join("cargo");
        os::write_program(&cargo, "#!/bin/sh\necho \"$*\"\nexit 7\n")?;
        let path = std::env::var("PATH")?;
        let command = keeps_what_passed();
        let ran = Command::new(&command[0])
            .args(&command[1..])
            .args(target.split(' '))
            .current_dir(tree)
            .env("PATH", format!("{}:{path}", tree.display()))
            .output()?;
        assert_eq!(ran.status.code(), Some(7), "the job ends as its tests do");
        Ok(String::from_utf8(ran.stdout)?)
    }

    #[test]
    fn the_job_keeps_what_passed_where_xtask_takes_its_words_and_else_still_runs()
    -> wf::anyhow::Result<()> {
        let words = "--no-fail-fast -p lane -p tracker --test check_runs --test news";
        let tree = tempfile::tempdir()?;
        assert_eq!(started_in(tree.path(), words)?, format!("test {words}\n"));
        let reads_them = KEEPS_WHAT_PASSED
            .split_whitespace()
            .find(|word| word.ends_with(".rs"))
            .unwrap_or_default();
        assert!(
            here().join("../..").join(reads_them).is_file(),
            "name in keeps_what_passed.sh the file of xtask that reads the words of cargo test, or the gate runs again what passed in a session's job"
        );
        let file = tree.path().join(reads_them);
        std::fs::create_dir_all(file.parent().unwrap_or(tree.path()))?;
        std::fs::write(file, "")?;
        assert_eq!(
            started_in(tree.path(), words)?,
            format!("run --quiet --package xtask -- test {words}\n")
        );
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
            choose(&packages, "-p greets --lib").map(|chosen| chosen.to_string()),
            Ok(String::from("-p greets --lib"))
        );
        let unknown = choose(&packages, "-p w --lib").err().unwrap_or_default();
        assert!(unknown.ends_with("one of greets"), "{unknown}");
        Ok(())
    }

    #[test]
    fn several_targets_go_to_one_cargo_test_that_runs_these_and_no_other() -> Result<(), String> {
        for (targets, started) in [
            (
                "-p lane --test check_runs -p tracker --test news",
                "--no-fail-fast -p lane -p tracker --test check_runs --test news",
            ),
            (
                "-p lane --lib  -p tracker --lib",
                "--no-fail-fast -p lane -p tracker --lib",
            ),
            (
                "-p lane --lib -p lane --test check_runs",
                "--no-fail-fast -p lane --lib --test check_runs",
            ),
            (
                "-p lane --lib --test check_runs --test build",
                "--no-fail-fast -p lane --lib --test check_runs --test build",
            ),
            (
                "-p lane --test needs -p tracker --test needs",
                "--no-fail-fast -p lane -p tracker --test needs",
            ),
            (
                "-p lane --lib -p harness --test offered",
                "--no-fail-fast -p lane -p wfactory --lib --test offered",
            ),
            (
                "-p harness --test offered -p wfactory --test offered",
                "-p wfactory --test offered",
            ),
        ] {
            assert_eq!(chosen(here(), targets)?, started, "{targets}");
        }
        Ok(())
    }

    #[test]
    fn targets_that_would_run_another_are_refused_with_the_calls_that_run_no_more() {
        for (targets, also, apart) in [
            (
                "-p lane --lib -p tracker --test news",
                "also runs -p tracker --lib,",
                r#": "-p lane --lib", "-p tracker --test news""#,
            ),
            (
                "-p lane --test needs -p tracker --test needs -p tracker --test news -p lane --lib",
                "also runs -p tracker --lib,",
                r#": "-p lane --test needs -p tracker --test needs -p tracker --test news", "-p lane --lib""#,
            ),
            (
                "-p tracker --test needs -p lane --test build",
                "also runs -p lane --test needs,",
                r#": "-p tracker --test needs", "-p lane --test build""#,
            ),
        ] {
            let why = chosen(here(), targets).err().unwrap_or_default();
            assert!(why.contains(also) && why.ends_with(apart), "{why}");
        }
    }

    #[test]
    fn a_library_that_leaves_its_tests_out_still_counts_as_run_by_lib() -> wf::anyhow::Result<()> {
        let dir = workspace_of(&[("a", "a"), ("b", "b")])?;
        std::fs::write(
            dir.path().join("b/Cargo.toml"),
            "[package]\nname = \"b\"\nedition = \"2024\"\n[lib]\ntest = false\n",
        )?;
        std::fs::create_dir_all(dir.path().join("b/tests"))?;
        std::fs::write(dir.path().join("b/tests/news.rs"), "")?;
        let why = chosen(dir.path(), "-p a --lib -p b --test news")
            .err()
            .unwrap_or_default();
        assert!(why.contains("also runs -p b --lib,"), "{why}");
        Ok(())
    }

    #[test]
    fn one_wrong_target_among_several_refuses_them_all_and_is_named() {
        for (targets, wrong) in [
            (
                "-p lane --lib -p tracker --test nope -p goals --lib",
                "\"-p tracker --test nope\" is not one test target of tracker",
            ),
            (
                "-p lane --lib -p nope --lib -p goals --lib",
                "\"-p nope --lib\" names no package",
            ),
            (
                "-p lane --test check_runs --test nope",
                "\"-p lane --test nope\" is not one test target of lane",
            ),
            ("-p lane --lib -p -p goals --lib", "\"-p\" names no package"),
        ] {
            let why = chosen(here(), targets).err().unwrap_or_default();
            assert!(why.starts_with(wrong), "{why}");
        }
    }
}
