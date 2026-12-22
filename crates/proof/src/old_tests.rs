use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::git;
use crate::rust_tests::{ModuleBody, RustTests, may_hold_tests};

const A_REGULAR_FILE: &str = "100";
const CRATE_ROOTS: [&str; 2] = ["lib.rs", "main.rs"];
const EVERY_TEST: &str = "every test";

pub struct OldTests {
    pub paths: Vec<OsString>,
    pub rewritten: Vec<(PathBuf, String)>,
    pub changed: Vec<OldTest>,
    pub changed_around_tests: BTreeSet<PathBuf>,
}

pub struct OldTest {
    pub file: PathBuf,
    pub name: String,
    pub by_case: bool,
    pub not_judged: Option<String>,
}

struct Change {
    path: PathBuf,
    base: Option<String>,
    candidate: Option<String>,
}

impl OldTests {
    pub fn between(top: &Path, base: &str, candidate: &str) -> anyhow::Result<OldTests> {
        let changes = changes(top, base, candidate)?;
        let only_in_base: BTreeSet<&Path> = changes
            .iter()
            .filter(|change| change.candidate.is_none())
            .map(|change| change.path.as_path())
            .collect();
        let mut old = OldTests {
            paths: Vec::new(),
            rewritten: Vec::new(),
            changed: Vec::new(),
            changed_around_tests: BTreeSet::new(),
        };
        for change in &changes {
            if !is_test_file(&change.path) {
                old.look_at_source(top, change)?;
            } else if change.base.is_some() {
                old.look_at_test_file(top, change)?;
            } else if is_found_by_cargo(top, &change.path)
                || twin(&change.path).is_some_and(|twin| only_in_base.contains(twin.as_path()))
            {
                old.paths.push(change.path.clone().into());
            }
        }
        Ok(old)
    }

    fn look_at_test_file(&mut self, top: &Path, change: &Change) -> anyhow::Result<()> {
        self.paths.push(change.path.clone().into());
        self.changed_around_tests.insert(change.path.clone());
        if !is_rust(&change.path) {
            return Ok(());
        }
        let base = content(top, change.base.as_deref())?;
        let candidate = content(top, change.candidate.as_deref())?;
        self.compare(&change.path, &base, &candidate, |_, _| None);
        Ok(())
    }

    fn look_at_source(&mut self, top: &Path, change: &Change) -> anyhow::Result<()> {
        if !is_rust(&change.path) || change.base.is_none() {
            return Ok(());
        }
        let base = content(top, change.base.as_deref())?;
        let candidate = content(top, change.candidate.as_deref())?;
        let mut cannot = None;
        if change.candidate.is_none() {
            cannot = Some(String::from(
                "the candidate has no such source file to put it in",
            ));
        } else if let Ok(old) = RustTests::read(&base) {
            match RustTests::read(&candidate) {
                Err(error) => cannot = Some(format!("cannot read the candidate's file: {error:#}")),
                Ok(new) if new.trailing_text() != old.trailing_text() => {
                    match new.with_trailing_of(&old) {
                        Ok(Some(text)) => {
                            self.rewritten.push((change.path.clone(), text));
                            self.changed_around_tests.insert(change.path.clone());
                        }
                        Ok(None) => {}
                        Err(error) => cannot = Some(format!("{error:#}")),
                    }
                }
                Ok(_) => {}
            }
        }
        self.compare(&change.path, &base, &candidate, |old, test| {
            cannot.clone().or_else(|| {
                (!old.is_trailing(test)).then(|| {
                    String::from(
                        "only test modules that end a source file are put back, and it is in none",
                    )
                })
            })
        });
        Ok(())
    }

    fn compare(
        &mut self,
        file: &Path,
        base: &str,
        candidate: &str,
        cannot: impl Fn(&RustTests<'_>, &crate::rust_tests::Test) -> Option<String>,
    ) {
        let old = match RustTests::read(base) {
            Ok(old) => old,
            Err(error) => {
                if may_hold_tests(base) {
                    self.changed.push(OldTest {
                        file: file.to_owned(),
                        name: String::from(EVERY_TEST),
                        by_case: false,
                        not_judged: Some(format!("cannot read the base's file: {error:#}")),
                    });
                }
                return;
            }
        };
        let new = RustTests::read(candidate).ok();
        for test in &old.tests {
            let kept = new.as_ref().is_some_and(|new| {
                new.tests
                    .iter()
                    .any(|now| now.name == test.name && new.text_of(now) == old.text_of(test))
            });
            if !kept {
                self.changed_around_tests.remove(file);
                self.changed.push(OldTest {
                    file: file.to_owned(),
                    name: test.name.clone(),
                    by_case: test.by_case,
                    not_judged: cannot(&old, test),
                });
            }
        }
        for found in &old.macros_with_tests {
            let kept = new.as_ref().is_some_and(|new| {
                new.macros_with_tests.iter().any(|now| {
                    now.name == found.name && new.text_of_macro(now) == old.text_of_macro(found)
                })
            });
            if !kept {
                self.changed_around_tests.remove(file);
                self.changed.push(OldTest {
                    file: file.to_owned(),
                    name: found.name.clone(),
                    by_case: false,
                    not_judged: Some(format!(
                        "its tests are written inside a macro, at line {} of the base's file, so they cannot be named",
                        old.line_of_macro(found)
                    )),
                });
            }
        }
    }
}

pub fn is_test_file(path: &Path) -> bool {
    path.file_name() == Some(OsStr::new("tests.rs"))
        || path
            .parent()
            .is_some_and(|parent| parent.iter().any(|part| part == "tests"))
}

pub fn name_in_its_crate(top: &Path, file: &Path, name: &str) -> String {
    let inside = in_package(top, file).with_extension("");
    let parts: Vec<String> = inside
        .iter()
        .map(|part| part.to_string_lossy().into_owned())
        .collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let mut modules = match parts.as_slice() {
        ["src", "bin", _] | ["tests", _] => &[],
        ["src", "bin", _, rest @ ..] => rest,
        ["tests", target, rest @ ..] if is_directory_target(top, file, target) => rest,
        ["src" | "tests", rest @ ..] => rest,
        rest => rest,
    };
    if let ["lib" | "main"] = modules {
        modules = &[];
    }
    if let [rest @ .., "mod"] = modules {
        modules = rest;
    }
    modules
        .iter()
        .chain(&[name])
        .copied()
        .collect::<Vec<_>>()
        .join("::")
}

pub fn is_replaced_by_an_inline_module(top: &Path, file: &Path) -> bool {
    let is_root = |name: &OsStr| CRATE_ROOTS.iter().any(|root| name == *root);
    if file.file_name().is_none_or(is_root) {
        return false;
    }
    let module = match file.file_name() {
        Some(name) if name == "mod.rs" => file.parent().unwrap_or(file).to_owned(),
        _ => file.with_extension(""),
    };
    let mut inline = false;
    for dir in module
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(package(top, file)))
    {
        let Ok(below) = module.strip_prefix(dir) else {
            continue;
        };
        let name = below
            .iter()
            .map(OsStr::to_string_lossy)
            .collect::<Vec<_>>()
            .join("::");
        let parents = CRATE_ROOTS
            .iter()
            .chain(&["mod.rs"])
            .map(|parent| dir.join(parent))
            .chain([dir.with_extension("rs")]);
        for parent in parents {
            let Ok(text) = std::fs::read_to_string(top.join(&parent)) else {
                continue;
            };
            let body = RustTests::read(&text)
                .ok()
                .and_then(|read| read.body_of_module(&name));
            if body.is_none() || is_replaced_by_an_inline_module(top, &parent) {
                continue;
            }
            if body == Some(ModuleBody::InItsOwnFile) {
                return false;
            }
            inline = true;
        }
    }
    inline
}

pub fn test_target(top: &Path, file: &Path) -> Option<(PathBuf, String)> {
    let inside = in_package(top, file);
    let tests = package(top, file).join("tests");
    let mut parts = inside.strip_prefix("tests").ok()?.iter();
    let first = Path::new(parts.next()?);
    let target = first.file_stem()?.to_string_lossy().into_owned();
    (parts.next().is_none() || is_directory_target(top, file, &target)).then_some((tests, target))
}

fn is_directory_target(top: &Path, file: &Path, target: &str) -> bool {
    top.join(package(top, file))
        .join("tests")
        .join(target)
        .join("main.rs")
        .is_file()
}

fn is_found_by_cargo(top: &Path, file: &Path) -> bool {
    in_package(top, file).starts_with("tests")
}

fn package<'a>(top: &Path, file: &'a Path) -> &'a Path {
    file.ancestors()
        .skip(1)
        .find(|dir| top.join(dir).join("Cargo.toml").is_file())
        .unwrap_or(Path::new(""))
}

fn in_package<'a>(top: &Path, file: &'a Path) -> &'a Path {
    file.strip_prefix(package(top, file)).unwrap_or(file)
}

fn twin(path: &Path) -> Option<PathBuf> {
    if path.file_name()? == "mod.rs" {
        return Some(path.parent()?.with_extension("rs"));
    }
    is_rust(path).then(|| path.with_extension("").join("mod.rs"))
}

fn is_rust(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("rs"))
}

fn content(top: &Path, blob: Option<&str>) -> anyhow::Result<String> {
    let Some(blob) = blob else {
        return Ok(String::new());
    };
    let bytes = git::bytes(top, &["cat-file", "blob", blob], &[])?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn changes(top: &Path, base: &str, candidate: &str) -> anyhow::Result<Vec<Change>> {
    let answer = git::bytes(
        top,
        &[
            "diff-tree",
            "-r",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "-z",
            base,
            candidate,
        ],
        &[],
    )?;
    let mut fields = git::fields(&answer);
    let mut changes = Vec::new();
    while let (Some(how), Some(path)) = (fields.next(), fields.next()) {
        let how = how.to_string_lossy();
        let mut parts = how.trim_start_matches(':').split(' ');
        let mut part = || {
            parts
                .next()
                .with_context(|| format!("cannot read git's {how:?}"))
        };
        let (old_mode, new_mode, old, new) = (part()?, part()?, part()?, part()?);
        let there =
            |mode: &str, blob: &str| mode.starts_with(A_REGULAR_FILE).then(|| blob.to_owned());
        changes.push(Change {
            path: PathBuf::from(path),
            base: there(old_mode, old),
            candidate: there(new_mode, new),
        });
    }
    Ok(changes)
}
