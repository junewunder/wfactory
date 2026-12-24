use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde_json::Value;

const TESTS_AS_JSON: [&str; 3] = [
    "test",
    "--no-run",
    "--message-format=json-render-diagnostics",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable {
    pub path: PathBuf,
    pub source: PathBuf,
    pub manifest: PathBuf,
    pub title: String,
    pub programs: Vec<(String, PathBuf)>,
}

impl Executable {
    fn package(&self) -> &Path {
        self.manifest.parent().unwrap_or(&self.manifest)
    }

    pub fn command(&self, threads: usize) -> Command {
        self.command_from(std::env::vars_os().map(|(variable, _)| variable), threads)
    }

    fn command_from(
        &self,
        inherited: impl IntoIterator<Item = OsString>,
        threads: usize,
    ) -> Command {
        let mut command = Command::new(&self.path);
        for variable in inherited {
            if is_about_xtasks_own_package(&variable) {
                command.env_remove(variable);
            }
        }
        command
            .current_dir(self.package())
            .env("CARGO_MANIFEST_DIR", self.package())
            .env("CARGO_MANIFEST_PATH", &self.manifest)
            .env("RUST_TEST_THREADS", threads.to_string())
            .envs(
                self.programs
                    .iter()
                    .map(|(name, path)| (format!("CARGO_BIN_EXE_{name}"), path)),
            );
        command
    }
}

fn is_about_xtasks_own_package(variable: &OsString) -> bool {
    variable
        .to_str()
        .is_some_and(|name| name.starts_with("CARGO_PKG_") || name == "OUT_DIR")
}

pub fn executables(root: &Path, which: &[String]) -> anyhow::Result<Vec<Executable>> {
    let mut building = crate::start(
        crate::cargo(root, &TESTS_AS_JSON)
            .args(which)
            .stdin(Stdio::null())
            .stdout(Stdio::piped()),
        crate::CARGO_REMEDY,
    )?;
    let messages = building
        .stdout
        .take()
        .context("cargo's messages are piped")?;
    let listed = listed_in(BufReader::new(messages));
    if !building.wait()?.success() {
        bail!("the tests do not build");
    }
    listed
}

pub fn target_folder(root: &Path) -> anyhow::Result<PathBuf> {
    let output = crate::start(
        crate::cargo(root, &["metadata", "--no-deps", "--format-version", "1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped()),
        crate::CARGO_REMEDY,
    )?
    .wait_with_output()?;
    if !output.status.success() {
        bail!("cargo metadata cannot say where the build folder is");
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).context("cargo metadata printed no JSON")?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .context("cargo metadata names no target_directory, so its format may have changed")
}

fn listed_in(messages: impl BufRead) -> anyhow::Result<Vec<Executable>> {
    let mut tests = Vec::new();
    let mut programs = Vec::new();
    for line in messages.lines() {
        let line = line?;
        let message: Value = serde_json::from_str(&line)
            .with_context(|| format!("cargo printed a line that is not JSON: {line}"))?;
        let Some(path) = message["executable"].as_str() else {
            continue;
        };
        let text = |value: &Value| {
            value
                .as_str()
                .map(String::from)
                .with_context(|| format!("cargo's message about an executable changed: {line}"))
        };
        let manifest = PathBuf::from(text(&message["manifest_path"])?);
        let target = &message["target"];
        if message["profile"]["test"] == true {
            let source = PathBuf::from(text(&target["src_path"])?);
            let of_the_package = manifest
                .parent()
                .and_then(|package| source.strip_prefix(package).ok())
                .unwrap_or(&source)
                .display();
            let is_integration_test = is_of_kind(target, "test");
            let title = if is_integration_test {
                format!("{of_the_package} ({path})")
            } else {
                format!("unittests {of_the_package} ({path})")
            };
            tests.push((
                is_integration_test,
                Executable {
                    path: path.into(),
                    source,
                    manifest,
                    title,
                    programs: Vec::new(),
                },
            ));
        } else if is_of_kind(target, "bin") {
            programs.push((manifest, text(&target["name"])?, PathBuf::from(path)));
        }
    }
    if tests.is_empty() {
        bail!("cargo named no test executable, so its messages may have changed");
    }
    Ok(tests
        .into_iter()
        .map(|(is_integration_test, mut test)| {
            if is_integration_test {
                test.programs = programs
                    .iter()
                    .filter(|(manifest, ..)| *manifest == test.manifest)
                    .map(|(_, name, path)| (name.clone(), path.clone()))
                    .collect();
            }
            test
        })
        .collect())
}

fn is_of_kind(target: &Value, kind: &str) -> bool {
    target["kind"]
        .as_array()
        .is_some_and(|kinds| kinds.iter().any(|of| of == kind))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn artifact(package: &str, kind: &str, source: &str, test: bool, executable: Value) -> String {
        json!({
            "reason": "compiler-artifact",
            "manifest_path": format!("/w/{package}/Cargo.toml"),
            "target": {"kind": [kind], "name": "tool", "src_path": format!("/w/{package}/{source}")},
            "profile": {"test": test},
            "executable": executable,
        })
        .to_string()
    }

    fn listed(lines: &[String]) -> anyhow::Result<Vec<Executable>> {
        listed_in(lines.join("\n").as_bytes())
    }

    #[test]
    fn only_test_executables_are_run_and_an_integration_test_is_told_its_packages_programs() {
        let found = listed(&[
            artifact("a", "custom-build", "build.rs", false, "/t/build".into()),
            json!({"reason": "build-script-executed"}).to_string(),
            artifact("a", "lib", "src/lib.rs", false, Value::Null),
            artifact("a", "lib", "src/lib.rs", true, "/t/a-1".into()),
            artifact("a", "test", "tests/t.rs", true, "/t/t-1".into()),
            artifact("a", "bin", "src/main.rs", false, "/t/tool-a".into()),
            artifact("b", "bin", "src/main.rs", false, "/t/tool-b".into()),
            artifact("b", "bin", "src/main.rs", true, "/t/b-1".into()),
            json!({"reason": "build-finished"}).to_string(),
        ])
        .unwrap();
        let told: Vec<(&str, usize)> = found
            .iter()
            .map(|test| (test.title.as_str(), test.programs.len()))
            .collect();
        assert_eq!(
            told,
            [
                ("unittests src/lib.rs (/t/a-1)", 0),
                ("tests/t.rs (/t/t-1)", 1),
                ("unittests src/main.rs (/t/b-1)", 0),
            ]
        );
        assert_eq!(found[1].programs[0], ("tool".into(), "/t/tool-a".into()));
    }

    #[test]
    fn a_test_never_reads_xtasks_package_as_its_own() {
        let test =
            &listed(&[artifact("a", "lib", "src/lib.rs", true, "/t/a-1".into())]).unwrap()[0];
        let inherited = [
            "PATH",
            "CARGO",
            "CARGO_PKG_NAME",
            "OUT_DIR",
            "CARGO_MANIFEST_DIR",
        ];
        let command = test.command_from(inherited.map(OsString::from), 3);
        let told: Vec<(&str, Option<&str>)> = command
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_str().unwrap(),
                    value.and_then(|value| value.to_str()),
                )
            })
            .collect();
        assert_eq!(
            told,
            [
                ("CARGO_MANIFEST_DIR", Some("/w/a")),
                ("CARGO_MANIFEST_PATH", Some("/w/a/Cargo.toml")),
                ("CARGO_PKG_NAME", None),
                ("OUT_DIR", None),
                ("RUST_TEST_THREADS", Some("3")),
            ]
        );
    }

    #[test]
    fn messages_that_name_no_test_or_cannot_be_read_never_pass_for_an_empty_suite() {
        let none = listed(&[artifact("a", "bin", "src/main.rs", false, "/t/tool".into())]);
        assert!(none.unwrap_err().to_string().contains("no test executable"));
        let unreadable = listed(&[String::from("Compiling a")]);
        assert!(unreadable.unwrap_err().to_string().contains("not JSON"));
    }
}
