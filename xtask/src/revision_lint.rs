use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use toml::Table;

use crate::code_words::code_words;
use crate::files;

const DEFINES_THE_MACRO: &str = "crates/wf/src/lib.rs";
const NAMES_THE_COMMIT: [&str; 2] = ["revision", "commit"];
const OPENS_A_CALL: [&str; 3] = ["(", "[", "{"];
const OF_GIT: [&str; 6] = [
    "HEAD",
    ".git",
    "refs",
    "packed-refs",
    "symbolic-ref",
    "reftable",
];

pub const MESSAGE: &str = "a library that takes in the checked-out commit compiles again at every commit, with every package that depends on it. Take the commit in at the program: call wf::revision!() in its src/main.rs or src/bin and hand it on when the program starts. A build script that has to follow git goes in a package that holds a program and no library";

#[derive(Debug, PartialEq, Eq)]
pub struct Follows {
    pub path: PathBuf,
    pub what: String,
}

struct Package {
    dir: PathBuf,
    is_library: bool,
    build_script: Option<PathBuf>,
}

impl Package {
    fn read(manifest: &Path) -> anyhow::Result<Option<Package>> {
        let text = std::fs::read_to_string(manifest)
            .with_context(|| format!("cannot read {}", manifest.display()))?;
        let table: Table = text
            .parse()
            .with_context(|| format!("cannot parse {}", manifest.display()))?;
        let (Some(package), Some(dir)) = (table.get("package"), manifest.parent()) else {
            return Ok(None);
        };
        let build_script = match package.get("build") {
            Some(toml::Value::String(named)) => Some(dir.join(named)),
            Some(toml::Value::Boolean(false)) => None,
            _ => Some(dir.join("build.rs")),
        };
        Ok(Some(Package {
            dir: dir.to_owned(),
            is_library: table.contains_key("lib") || dir.join("src/lib.rs").is_file(),
            build_script: build_script.filter(|script| script.is_file()),
        }))
    }

    fn compiles_only_a_program(&self, source: &Path) -> bool {
        source.strip_prefix(self.dir.join("src")).is_ok_and(|file| {
            !self.is_library || file == Path::new("main.rs") || file.starts_with("bin")
        })
    }
}

fn names_as_a_word(text: &str, name: &str) -> bool {
    let runs_on = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    text.match_indices(name).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(runs_on)
            && !text[at + name.len()..].chars().next().is_some_and(runs_on)
    })
}

fn followed_by_the_script(source: &str) -> Option<&'static str> {
    let words = code_words(source);
    OF_GIT.into_iter().find(|name| {
        words
            .iter()
            .any(|word| word.contains('"') && names_as_a_word(word, name))
    })
}

fn calls_the_macro(source: &str) -> bool {
    code_words(source).windows(3).any(|words| {
        NAMES_THE_COMMIT.contains(&words[0]) && words[1] == "!" && OPENS_A_CALL.contains(&words[2])
    })
}

pub fn scan(
    root: &Path,
    manifests: &[PathBuf],
    sources: &[PathBuf],
) -> anyhow::Result<Vec<Follows>> {
    let relative = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_owned();
    let mut packages = Vec::new();
    for manifest in manifests {
        if manifest
            .file_name()
            .is_some_and(|name| name == "Cargo.toml")
        {
            packages.extend(Package::read(manifest)?);
        }
    }
    let mut found = Vec::new();
    for package in packages.iter().filter(|package| package.is_library) {
        let Some(script) = &package.build_script else {
            continue;
        };
        let source = std::fs::read_to_string(script)
            .with_context(|| format!("cannot read {}", script.display()))?;
        if let Some(name) = followed_by_the_script(&source) {
            found.push(Follows {
                path: relative(script),
                what: format!("the build script of a library reads git's {name}"),
            });
        }
    }
    for source in sources {
        if relative(source) == Path::new(DEFINES_THE_MACRO)
            || packages
                .iter()
                .any(|package| package.compiles_only_a_program(source))
        {
            continue;
        }
        if calls_the_macro(&std::fs::read_to_string(source)?) {
            found.push(Follows {
                path: relative(source),
                what: String::from("wf::revision!() is called outside a program's own source"),
            });
        }
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let manifests = files::with_extension(root, "toml")?;
    let sources = files::with_extension(root, "rs")?;
    let found = scan(root, &manifests, &sources)?;
    if found.is_empty() {
        return Ok(());
    }
    for follows in &found {
        eprintln!("{}: {}", follows.path.display(), follows.what);
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Follows, scan};

    const WATCHES_HEAD: &str =
        "fn main() { println!(\"cargo::rerun-if-changed=../../.git/HEAD\"); }";
    const CALLS: &str = "fn main() { wf::plain_main(wf::revision!()) }";

    fn found(files: &[(&str, &str)]) -> Vec<Follows> {
        let root = tempfile::tempdir().unwrap();
        let written: Vec<PathBuf> = files
            .iter()
            .map(|(relative, text)| {
                let path = root.path().join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
                path
            })
            .collect();
        let (manifests, sources): (Vec<PathBuf>, Vec<PathBuf>) = written
            .into_iter()
            .partition(|path| path.extension().unwrap() == "toml");
        scan(root.path(), &manifests, &sources).unwrap()
    }

    fn script_of_a_library(source: &str) -> Vec<Follows> {
        found(&[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/src/lib.rs", ""),
            ("crates/a/build.rs", source),
        ])
    }

    #[test]
    fn a_library_whose_build_script_follows_head_or_a_branch_is_found_however_it_is_asked() {
        for source in [
            WATCHES_HEAD,
            "fn main() { watch(&git(&[\"rev-parse\", \"--git-path\", \"HEAD\"])); }",
            "fn main() { println!(\"cargo:rerun-if-changed=../.git/refs/heads/main\"); }",
            "fn main() { let branch = git(&[\"symbolic-ref\", \"-q\"]); }",
            "fn main() { let dir = root.join(\".git\"); }",
        ] {
            let found = script_of_a_library(source);
            assert_eq!(found.len(), 1, "{source}: {found:?}");
            assert_eq!(found[0].path, Path::new("crates/a/build.rs"));
        }
    }

    #[test]
    fn a_library_named_in_its_manifest_and_a_script_under_another_name_are_read_too() {
        let found = found(&[
            (
                "crates/a/Cargo.toml",
                "[package]\nname = \"a\"\nbuild = \"made.rs\"\n[lib]\npath = \"a.rs\"\n",
            ),
            ("crates/a/a.rs", ""),
            ("crates/a/made.rs", WATCHES_HEAD),
        ]);
        assert_eq!(found.len(), 1, "{found:?}");
    }

    #[test]
    fn a_library_whose_build_script_reads_its_own_files_is_left_alone() {
        for source in [
            "fn main() { println!(\"cargo::rerun-if-changed=changes\"); }",
            "fn main() { println!(\"cargo::rerun-if-changed=OVERHEAD.gitignore\"); }",
        ] {
            assert_eq!(script_of_a_library(source), Vec::new(), "{source}");
        }
    }

    #[test]
    fn a_package_that_holds_only_a_program_may_follow_the_commit() {
        let found = found(&[
            ("Cargo.toml", "[workspace]\n"),
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/src/main.rs", CALLS),
            ("crates/a/src/version.rs", CALLS),
            ("crates/a/build.rs", WATCHES_HEAD),
        ]);
        assert_eq!(found, Vec::new());
    }

    #[test]
    fn the_macro_is_called_only_where_a_program_is_compiled() {
        let found = found(&[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/src/lib.rs", CALLS),
            ("crates/a/src/main.rs", CALLS),
            ("crates/a/src/bin/seed.rs", CALLS),
            ("crates/a/tests/version.rs", CALLS),
        ]);
        let paths: Vec<&Path> = found.iter().map(|found| found.path.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("crates/a/src/lib.rs"),
                Path::new("crates/a/tests/version.rs")
            ]
        );
    }

    fn in_a_library(source: &str) -> Vec<Follows> {
        found(&[
            ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n"),
            ("crates/a/src/lib.rs", source),
        ])
    }

    #[test]
    fn a_comparison_with_a_revision_or_a_commit_is_no_call_of_the_macro() {
        for source in [
            "fn moved(a: &Pin, b: &str) -> bool { a.revision != b }",
            "fn moved(a: &Pin, b: &str) -> bool { a.commit!=b }",
            "fn moved(revision: &str, b: &str) -> bool { revision != (b) }",
        ] {
            assert_eq!(in_a_library(source), Vec::new(), "{source}");
        }
    }

    #[test]
    fn the_macro_is_found_with_any_bracket_and_space() {
        for source in [
            "fn at() { wf::revision!() }",
            "fn at() { wf::revision! [] }",
            "fn at() { revision ! {} }",
            "fn at() { wf::commit!() }",
        ] {
            assert_eq!(in_a_library(source).len(), 1, "{source}");
        }
    }
}
