#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::{Asked, Lints, Listing, Named, Offered, Why, list, list_named, not_run_by};

const LINT: &str = r#"{"scripts": {"lint": "eslint ."}}"#;
const CI: &str = "on: pull_request\njobs:\n  a:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make generated-check\n";

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn repository(files: &[(&str, &str)]) -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    for (name, text) in files {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "one"]);
    repo
}

fn with_a_project_inside() -> tempfile::TempDir {
    repository(&[
        ("LICENSE", ""),
        ("README.md", ""),
        (".github/workflows/ci.yml", CI),
        ("package.json", LINT),
        ("packages/ui/LICENSE", ""),
        ("packages/ui/README.md", ""),
        ("packages/ui/package.json", LINT),
        ("reference/a/LICENSE", ""),
        ("reference/a/README.md", ""),
        ("reference/a/.github/workflows/ci.yml", CI),
        ("reference/a/package.json", LINT),
        ("reference/a/deep/Makefile", "test:\n\tgo test ./...\n"),
        ("reference/a/deep/justfile", "build:\n    cargo build\n"),
        (
            "reference/a/deep/.cargo/config.toml",
            "[alias]\nt = \"test\"\n",
        ),
        ("reference/a/deep/pyproject.toml", "[tool.ruff]\n"),
        ("reference/a/node_modules/x/package.json", LINT),
    ])
}

fn read_from(listing: &Listing) -> Vec<&str> {
    let mut files: Vec<&str> = listing
        .checks
        .iter()
        .map(|check| check.script.file.as_str())
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

fn left_out(listing: &Listing) -> Vec<(&str, &Why, usize, usize)> {
    listing
        .left_out
        .iter()
        .map(|left| (left.folder.as_str(), &left.why, left.files, left.of))
        .collect()
}

fn a_project() -> Why {
    Why::AProjectOfItsOwn {
        licence: String::from("LICENSE"),
        readme: String::from("README.md"),
        ci: String::from(".github"),
    }
}

fn named(include: &[&str], exclude: &[&str]) -> Named {
    let owned = |folders: &[&str]| folders.iter().map(ToString::to_string).collect();
    Named {
        include: owned(include),
        exclude: owned(exclude),
    }
}

const OWN: [&str; 2] = ["package.json", "packages/ui/package.json"];

#[test]
fn a_project_kept_inside_is_left_out_and_named_and_a_package_with_a_licence_is_kept() {
    let repo = with_a_project_inside();
    let listing = list(repo.path()).unwrap();
    assert_eq!(read_from(&listing), OWN);
    assert_eq!(
        left_out(&listing),
        [
            ("reference/a", &a_project(), 8, 9),
            ("reference/a/node_modules", &Why::InstalledOrBuilt, 1, 1),
        ]
    );
    assert_eq!(listing.not_on_disk, 0);
}

#[test]
fn a_folder_named_in_is_read_by_every_source_and_one_named_out_by_none() {
    let repo = with_a_project_inside();
    let listing = list_named(repo.path(), &named(&["./reference/a/"], &[])).unwrap();
    let of_the_project = [
        "reference/a/deep/.cargo/config.toml",
        "reference/a/deep/Makefile",
        "reference/a/deep/justfile",
        "reference/a/deep/pyproject.toml",
        "reference/a/package.json",
    ];
    assert_eq!(read_from(&listing), [&OWN[..], &of_the_project].concat());
    assert_eq!(listing.left_out.len(), 1, "{:?}", listing.left_out);

    let asked = named(&["reference"], &["reference/a/deep", "packages"]);
    let listing = list_named(repo.path(), &asked).unwrap();
    assert_eq!(
        read_from(&listing),
        ["package.json", "reference/a/package.json"]
    );
    assert_eq!(
        left_out(&listing)[..2],
        [
            ("packages", &Why::Named, 3, 3),
            ("reference/a/deep", &Why::Named, 4, 4),
        ]
    );

    for (asked, says) in [
        (named(&["gone"], &[]), "git lists no file in gone"),
        (
            named(&[], &["../a"]),
            "../a is not a folder of the repository",
        ),
        (
            named(&["packages"], &["packages/"]),
            "packages is named both to be read and to be left out",
        ),
    ] {
        let error = list_named(repo.path(), &asked).unwrap_err().to_string();
        assert!(error.starts_with(says), "{error}");
    }
}

#[test]
fn paths_marked_in_gitattributes_are_left_out_and_a_project_can_be_kept_there() {
    let repo = with_a_project_inside();
    let write = |name: &str, text: &str| {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        ".gitattributes",
        "theirs/** linguist-vendored\n\
         theirs/ours/** -linguist-vendored\n\
         *.gen.json linguist-generated=true\n\
         out/** linguist-generated\n\
         pnpm-lock.yaml linguist-generated\n\
         reference/a -linguist-vendored\n",
    );
    for name in [
        "theirs/b/package.json",
        "theirs/ours/package.json",
        "out/x/package.json",
    ] {
        write(name, LINT);
    }
    write("pnpm-lock.yaml", "");
    write("tools/a.gen.json", "");
    write("tools/b.json", "");
    let listing = list(repo.path()).unwrap();
    assert_eq!(
        left_out(&listing),
        [
            (".", &Why::MarkedGenerated, 1, 23),
            ("out", &Why::MarkedGenerated, 1, 1),
            ("reference/a/node_modules", &Why::InstalledOrBuilt, 1, 1),
            ("theirs/b", &Why::MarkedVendored, 1, 1),
            ("tools", &Why::MarkedGenerated, 1, 2),
        ]
    );
    let read = read_from(&listing);
    assert!(read.contains(&"theirs/ours/package.json"), "{read:?}");
    assert!(read.contains(&"reference/a/package.json"), "{read:?}");
    assert_eq!(listing.checks[0].script.command, "pnpm run lint");
}

#[test]
fn a_workflow_left_out_by_a_mark_is_named_and_not_passed_over_in_silence() {
    let repo = repository(&[
        (".github/workflows/ci.yml", CI),
        (".gitattributes", "*.yml linguist-generated\n"),
    ]);
    let asked = Asked {
        offered: &[Offered {
            check: "lint",
            command: &[String::from("true")],
        }],
        changed: &[String::from("a.txt")],
        base: "main",
    };
    let found = not_run_by(repo.path(), &asked).unwrap();
    assert_eq!(found.steps, []);
    assert_eq!(found.not_read, list(repo.path()).unwrap().not_read);
    assert_eq!(found.not_read[0].file, ".github/workflows/ci.yml");
    assert!(found.not_read[0].error.contains("linguist-generated"));
}

#[test]
fn a_lint_switched_on_in_somebody_elses_settings_is_not_the_repositorys() {
    let settings = "[lints.clippy]\nunwrap_used = \"deny\"\n";
    let repo = repository(&[
        ("theirs/COPYING", ""),
        ("theirs/README", ""),
        ("theirs/.circleci/config.yml", ""),
        ("theirs/Cargo.toml", settings),
    ]);
    let configured = || {
        let lints = Lints::of(repo.path()).unwrap();
        lints.configured_in("unwrap_used").map(str::to_owned)
    };
    assert_eq!(configured(), None);
    std::fs::write(repo.path().join("Cargo.toml"), settings).unwrap();
    assert_eq!(configured().as_deref(), Some("Cargo.toml"));
}

#[test]
fn in_a_sparse_checkout_a_file_that_is_not_on_disk_is_skipped_and_counted() {
    let repo = with_a_project_inside();
    let whole = list(repo.path()).unwrap();
    git(repo.path(), &["sparse-checkout", "set", "packages/ui"]);
    assert!(!repo.path().join("reference").exists());
    let sparse = list(repo.path()).unwrap();
    assert_eq!(
        sparse,
        Listing {
            ci: sparse.ci.clone(),
            not_on_disk: 1,
            ..whole.clone()
        }
    );
    assert_eq!((whole.ci.len(), sparse.ci.len()), (1, 0));

    git(repo.path(), &["sparse-checkout", "set", "reference"]);
    let sparse = list(repo.path()).unwrap();
    assert_eq!(read_from(&sparse), ["package.json"]);
    assert_eq!(sparse.not_on_disk, 4);
    assert_eq!(sparse.left_out, whole.left_out);
    assert_eq!(sparse.not_read, []);
}

#[test]
fn in_a_shallow_clone_the_answer_is_the_same() {
    let repo = with_a_project_inside();
    git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    let clone = tempfile::tempdir().unwrap();
    let from = format!("file://{}", repo.path().display());
    git(clone.path(), &["clone", "-q", "--depth", "1", &from, "."]);
    assert!(clone.path().join(".git/shallow").exists());
    let whole = list(repo.path()).unwrap();
    let shallow = list(clone.path()).unwrap();
    assert_eq!(
        shallow,
        Listing {
            top: shallow.top.clone(),
            ..whole
        }
    );
}
