use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail, ensure};
use serde::Deserialize;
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

#[derive(Debug)]
pub struct Part {
    pub manifest: PathBuf,
    pub name: String,
    pub source: PathBuf,
    pub is_program: bool,
}

#[derive(Debug, Default)]
pub struct Built {
    pub tests: Vec<Executable>,
    pub parts: Vec<Part>,
    pub written_by_build_scripts: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Needed {
    pub manifest: PathBuf,
    pub renamed: Option<String>,
}

#[derive(Debug)]
pub struct Workspace {
    pub root: PathBuf,
    pub target_folder: PathBuf,
    pub needs: BTreeMap<PathBuf, Vec<Needed>>,
    pub tests: BTreeMap<PathBuf, Vec<String>>,
    pub targets: BTreeMap<(String, Vec<String>), PathBuf>,
}

impl Executable {
    pub fn package(&self) -> &Path {
        self.manifest.parent().unwrap_or(&self.manifest)
    }

    pub fn command(&self, threads: usize) -> Command {
        let inherited = std::env::vars_os().map(|(variable, _)| variable);
        let mut command = self.command_from(inherited, threads);
        names_the_temporary_folder_as_git_does(&mut command, &std::env::temp_dir());
        command
    }

    pub fn tests_listed(&self, args: &[&str]) -> anyhow::Result<Vec<String>> {
        let output = self
            .command(1)
            .args(["--list", "--format=terse"])
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "{} could not list its tests",
            self.title
        );
        Ok(String::from_utf8(output.stdout)?
            .lines()
            .filter_map(|line| line.strip_suffix(": test"))
            .map(String::from)
            .collect())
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

fn names_the_temporary_folder_as_git_does(command: &mut Command, folder: &Path) {
    if let Ok(real) = folder.canonicalize()
        && real != folder
    {
        command.env("TMPDIR", real);
    }
}

fn is_about_xtasks_own_package(variable: &OsString) -> bool {
    variable
        .to_str()
        .is_some_and(|name| name.starts_with("CARGO_PKG_") || name == "OUT_DIR")
}

pub fn executables(root: &Path, which: &[String]) -> anyhow::Result<Vec<Executable>> {
    Ok(built(root, which)?.tests)
}

pub fn built(root: &Path, which: &[String]) -> anyhow::Result<Built> {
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

impl Workspace {
    pub fn of(root: &Path) -> anyhow::Result<Workspace> {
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
        let metadata: Metadata = serde_json::from_slice(&output.stdout).context(
            "cargo metadata prints what xtask cannot read, so its format may have changed",
        )?;
        Ok(Workspace {
            root: metadata.workspace_root,
            target_folder: metadata.target_directory,
            tests: metadata
                .packages
                .iter()
                .flat_map(|package| {
                    let targets = package.targets.iter();
                    targets.filter_map(|target| Some((target.src_path.clone(), target.words()?)))
                })
                .collect(),
            targets: metadata
                .packages
                .iter()
                .flat_map(|package| {
                    package.targets.iter().filter_map(|target| {
                        let named = (package.name.clone(), target.words()?);
                        Some((named, target.src_path.clone()))
                    })
                })
                .collect(),
            needs: metadata
                .packages
                .into_iter()
                .map(|package| (package.manifest_path, needed_by(package.dependencies)))
                .collect(),
        })
    }
}

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    target_directory: PathBuf,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    name: String,
    test: bool,
    src_path: PathBuf,
}

impl Target {
    fn words(&self) -> Option<Vec<String>> {
        let kind = self.kind.first().filter(|_| self.test)?;
        match kind.as_str() {
            "test" | "bin" => Some(vec![format!("--{kind}"), self.name.clone()]),
            "lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" => {
                Some(vec![String::from("--lib")])
            }
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Dependency {
    path: Option<PathBuf>,
    rename: Option<String>,
}

fn needed_by(dependencies: Vec<Dependency>) -> Vec<Needed> {
    dependencies
        .into_iter()
        .filter_map(|dependency| {
            Some(Needed {
                manifest: dependency.path?.join("Cargo.toml"),
                renamed: dependency.rename.map(|name| in_code(&name)),
            })
        })
        .collect()
}

fn in_code(name: &str) -> String {
    name.replace('-', "_")
}

fn listed_in(messages: impl BufRead) -> anyhow::Result<Built> {
    let mut tests = Vec::new();
    let mut parts = Vec::new();
    let mut programs = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut written = Vec::new();
    for line in messages.lines() {
        let line = line?;
        let message: Value = serde_json::from_str(&line)
            .with_context(|| format!("cargo printed a line that is not JSON: {line}"))?;
        let text = |value: &Value| {
            value
                .as_str()
                .map(String::from)
                .with_context(|| format!("cargo's message about what it built changed: {line}"))
        };
        let package = message["package_id"].as_str().map(String::from);
        if let (Some(package), Some(folder)) = (&package, message["out_dir"].as_str()) {
            written.push((package.clone(), PathBuf::from(folder)));
        }
        if let (Some(package), Some(manifest)) = (package, message["manifest_path"].as_str()) {
            manifests.insert(package, PathBuf::from(manifest));
        }
        let target = &message["target"];
        let is_program = is_of_kind(target, "bin");
        if message["profile"]["test"] == false && (is_program || is_of_kind(target, "lib")) {
            parts.push(Part {
                manifest: PathBuf::from(text(&message["manifest_path"])?),
                name: in_code(&text(&target["name"])?),
                source: PathBuf::from(text(&target["src_path"])?),
                is_program,
            });
        }
        let Some(path) = message["executable"].as_str() else {
            continue;
        };
        let manifest = PathBuf::from(text(&message["manifest_path"])?);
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
        } else if is_program {
            programs.push((manifest, text(&target["name"])?, PathBuf::from(path)));
        }
    }
    if tests.is_empty() {
        bail!("cargo named no test executable, so its messages may have changed");
    }
    let tests = tests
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
        .collect();
    let mut written_by_build_scripts: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for (package, folder) in written {
        if let Some(manifest) = manifests.get(&package) {
            let folders = written_by_build_scripts.entry(manifest.clone());
            folders.or_default().insert(folder);
        }
    }
    Ok(Built {
        tests,
        parts,
        written_by_build_scripts,
    })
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

    fn built(lines: &[String]) -> anyhow::Result<Built> {
        listed_in(lines.join("\n").as_bytes())
    }

    fn listed(lines: &[String]) -> anyhow::Result<Vec<Executable>> {
        Ok(built(lines)?.tests)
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
    fn the_libraries_and_programs_a_test_may_run_are_listed_without_macros_and_tests() {
        let parts = built(&[
            artifact("a", "custom-build", "build.rs", false, "/t/build".into()),
            artifact("a", "lib", "src/lib.rs", false, Value::Null),
            artifact("a", "lib", "src/lib.rs", true, "/t/a-1".into()),
            artifact("a", "bin", "src/main.rs", false, "/t/tool".into()),
            artifact("m", "proc-macro", "src/lib.rs", false, Value::Null),
        ])
        .unwrap()
        .parts;
        let parts: Vec<(&Path, bool)> = parts
            .iter()
            .map(|part| (part.source.as_path(), part.is_program))
            .collect();
        assert_eq!(
            parts,
            [
                (Path::new("/w/a/src/lib.rs"), false),
                (Path::new("/w/a/src/main.rs"), true)
            ]
        );
    }

    #[test]
    fn every_folder_a_build_script_writes_to_is_listed_for_its_package() {
        let of = |package: &str, line: &str| {
            let mut message: Value = serde_json::from_str(line).unwrap();
            message["package_id"] = package.into();
            message.to_string()
        };
        let ran = |package: &str, folder: &str| {
            json!({"reason": "build-script-executed", "package_id": package, "out_dir": folder})
                .to_string()
        };
        let written = built(&[
            of(
                "a",
                &artifact("a", "custom-build", "build.rs", false, "/t/build".into()),
            ),
            ran("a", "/t/a-1/out"),
            ran("a", "/t/a-2/out"),
            of(
                "b",
                &artifact("b", "lib", "src/lib.rs", true, "/t/b-1".into()),
            ),
        ])
        .unwrap()
        .written_by_build_scripts;
        let folders = ["/t/a-1/out", "/t/a-2/out"].map(PathBuf::from).into();
        assert_eq!(
            written,
            [(PathBuf::from("/w/a/Cargo.toml"), folders)].into()
        );
    }

    #[test]
    fn a_temporary_folder_behind_a_link_as_on_a_mac_is_given_to_the_tests_by_its_real_path() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        let link = real.with_file_name("link");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for (folder, given) in [(&link, Some(&real)), (&real, None)] {
            let mut command = Command::new("a-test");
            names_the_temporary_folder_as_git_does(&mut command, folder);
            let told: Vec<_> = command.get_envs().filter_map(|(_, value)| value).collect();
            assert_eq!(told, Vec::from_iter(given.map(|real| real.as_os_str())));
        }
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
