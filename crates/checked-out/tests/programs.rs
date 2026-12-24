#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const MACRO_SOURCE: &str = include_str!("../src/lib.rs");
const CARGO_CONFIG: &str = include_str!("../../../.cargo/config.toml");
const PROGRAM: &str = "fn main() { println!(\"{} {}\", library::ONE, checked_out::commit!()); }\n";

struct Sources {
    dir: tempfile::TempDir,
}

impl Sources {
    fn without_git() -> Sources {
        let sources = Sources {
            dir: tempfile::tempdir().unwrap(),
        };
        let wf = sources.wf();
        write(
            &wf.join("Cargo.toml"),
            "[workspace]\nresolver = \"3\"\nmembers = [\"crates/*\"]\n",
        );
        write(&wf.join(".gitignore"), "target\n");
        write(&wf.join(".cargo/config.toml"), CARGO_CONFIG);
        package(&wf.join("crates/checked-out"), "[lib]\nproc-macro = true\n");
        write(&wf.join("crates/checked-out/src/lib.rs"), MACRO_SOURCE);
        package(&wf.join("crates/library"), "");
        write(
            &wf.join("crates/library/src/lib.rs"),
            "pub const ONE: u8 = 1;\n",
        );
        package(&wf.join("crates/program"), &depends_on(".."));
        write(&wf.join("crates/program/src/main.rs"), PROGRAM);
        sources
    }

    fn committed(init: &[&str]) -> Sources {
        let sources = Sources::without_git();
        starts_a_repository(&sources.wf(), init);
        sources
    }

    fn wf(&self) -> PathBuf {
        self.dir.path().join("wf")
    }
}

fn depends_on(crates: &str) -> String {
    format!(
        "[dependencies]\nchecked-out = {{ path = \"{crates}/checked-out\" }}\nlibrary = {{ path = \"{crates}/library\" }}\n"
    )
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn package(dir: &Path, rest: &str) {
    let name = dir.file_name().unwrap().to_str().unwrap();
    write(
        &dir.join("Cargo.toml"),
        &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{rest}"),
    );
}

fn starts_a_repository(repo: &Path, init: &[&str]) {
    git(repo, &[&["init", "-q", "-b", "main"], init].concat());
    git(repo, &["add", "-A"]);
    commit(repo);
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@localhost")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@localhost")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(repo: &Path) {
    git(repo, &["commit", "-q", "--allow-empty", "-m", "next"]);
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"])
}

fn cargo_builds(checkout: &Path, target: &Path) -> Output {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["build", "--release", "--offline", "--message-format=json"])
        .current_dir(checkout)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .unwrap()
}

struct Built {
    names: String,
    compiled: Vec<String>,
}

fn built_in(checkout: &Path, target: &Path) -> Built {
    let output = cargo_builds(checkout, target);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let compiled = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|message| message["reason"] == "compiler-artifact" && message["fresh"] == false)
        .map(|message| message["target"]["name"].as_str().unwrap().to_owned())
        .collect();
    let ran = Command::new(target.join("release/program"))
        .output()
        .unwrap();
    let printed = String::from_utf8(ran.stdout).unwrap();
    Built {
        names: printed.trim().strip_prefix("1 ").unwrap().to_owned(),
        compiled,
    }
}

fn built(checkout: &Path) -> Built {
    built_in(checkout, &checkout.join("target"))
}

fn names_every_commit_checked_out(init: &[&str]) {
    let sources = Sources::committed(init);
    let wf = sources.wf();
    assert_eq!(built(&wf).names, head(&wf));
    assert_eq!(built(&wf).compiled, Vec::<String>::new());
    let steps: [(&str, &[&[&str]]); 7] = [
        ("a commit", &[]),
        ("a commit on a packed branch", &[&["pack-refs", "--all"]]),
        ("a commit on no branch", &[&["checkout", "-q", "--detach"]]),
        (
            "a commit back on the packed branch",
            &[&["pack-refs", "--all"], &["checkout", "-q", "main"]],
        ),
        (
            "a commit on a new branch",
            &[&["checkout", "-q", "-b", "a/b"]],
        ),
        ("a commit after a reset", &[&["reset", "-q", "HEAD~1"]]),
        ("a commit after a gc", &[&["gc", "-q"]]),
    ];
    for (step, before) in steps {
        for args in before {
            git(&wf, args);
            assert_eq!(built(&wf).names, head(&wf), "{step}: {args:?}");
        }
        commit(&wf);
        let built = built(&wf);
        assert_eq!(built.names, head(&wf), "{step}");
        assert_eq!(built.compiled, ["program"], "{step}");
    }
}

#[test]
fn a_release_program_names_each_next_commit_and_no_library_compiles_again() {
    names_every_commit_checked_out(&[]);
}

#[test]
fn a_repository_that_keeps_its_branches_in_reftables_is_followed_too() {
    let probe = tempfile::tempdir().unwrap();
    let init = ["init", "-q", "--ref-format=reftable"];
    let known = Command::new("git")
        .args(init)
        .current_dir(probe.path())
        .output()
        .unwrap();
    if known.status.success() {
        names_every_commit_checked_out(&init[2..]);
    }
}

#[test]
fn a_program_in_another_repository_names_the_commit_of_the_macros_checkout_and_not_its_own() {
    let sources = Sources::committed(&[]);
    let wf = sources.wf();
    let other = sources.dir.path().join("program");
    package(&other, &depends_on("../wf/crates"));
    write(&other.join("src/main.rs"), PROGRAM);
    write(&other.join(".gitignore"), "target\n");
    starts_a_repository(&other, &[]);
    commit(&other);
    assert_ne!(head(&other), head(&wf));
    assert_eq!(built(&other).names, head(&wf));
    commit(&other);
    assert_eq!(built(&other).compiled, Vec::<String>::new());
    commit(&wf);
    let built = built(&other);
    assert_eq!(built.names, head(&wf));
    assert_eq!(built.compiled, ["program"]);
}

#[test]
fn work_trees_that_share_a_target_directory_each_name_their_own_commit() {
    let sources = Sources::committed(&[]);
    let wf = sources.wf();
    let tree = sources.dir.path().join("tree");
    let target = sources.dir.path().join("target");
    git(
        &wf,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            tree.to_str().unwrap(),
        ],
    );
    commit(&tree);
    assert_ne!(head(&tree), head(&wf));
    for checkout in [&wf, &tree, &wf, &tree] {
        assert_eq!(built_in(checkout, &target).names, head(checkout));
    }
}

fn copied_with_its_times(from: &Path, to: &Path) {
    let copied = Command::new("cp")
        .arg("-Rp")
        .args([from, to])
        .status()
        .unwrap();
    assert!(copied.success());
}

#[test]
fn a_copied_checkout_names_its_own_commit_and_no_library_compiles_again() {
    let sources = Sources::committed(&[]);
    let wf = sources.wf();
    let copy = sources.dir.path().join("copy");
    let first = head(&wf);
    assert_eq!(built(&wf).names, first);
    copied_with_its_times(&wf, &copy);
    commit(&copy);
    assert_ne!(head(&copy), first);
    for _ in 0..2 {
        let built = built(&copy);
        assert_eq!(built.names, head(&copy));
        assert_eq!(built.compiled, ["program"]);
        commit(&copy);
    }
    assert_eq!(built(&wf).names, first);
}

#[test]
fn a_moved_checkout_names_its_own_commit_also_when_another_one_takes_its_place() {
    let sources = Sources::committed(&[]);
    let wf = sources.wf();
    let moved = sources.dir.path().join("moved");
    built(&wf);
    std::fs::rename(&wf, &moved).unwrap();
    for _ in 0..2 {
        assert_eq!(built(&moved).names, head(&moved));
        commit(&moved);
    }
    copied_with_its_times(&moved, &wf);
    commit(&wf);
    assert_ne!(head(&wf), head(&moved));
    for checkout in [&moved, &wf] {
        let built = built(checkout);
        assert_eq!(built.names, head(checkout));
        assert_eq!(built.compiled, ["program"]);
    }
}

#[test]
fn a_program_copied_with_the_checkout_it_depends_on_names_the_commit_of_the_copy() {
    let sources = Sources::committed(&[]);
    let both = sources.dir.path().join("both");
    std::fs::create_dir(&both).unwrap();
    std::fs::rename(sources.wf(), both.join("wf")).unwrap();
    let program = both.join("program");
    package(&program, &depends_on("../wf/crates"));
    write(&program.join("src/main.rs"), PROGRAM);
    assert_eq!(built(&program).names, head(&both.join("wf")));
    let copy = sources.dir.path().join("copy");
    copied_with_its_times(&both, &copy);
    commit(&copy.join("wf"));
    assert_eq!(built(&copy.join("program")).names, head(&copy.join("wf")));
}

fn refused(checkout: &Path) -> String {
    let output = cargo_builds(checkout, &checkout.join("target"));
    assert!(!output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_repository_without_a_commit_is_refused_until_its_first_one() {
    let sources = Sources::without_git();
    let wf = sources.wf();
    git(&wf, &["init", "-q", "-b", "main"]);
    let said = refused(&wf);
    assert!(said.contains("commit once"), "{said}");
    commit(&wf);
    assert_eq!(built(&wf).names, head(&wf));
}

#[test]
fn a_branch_whose_next_commit_would_go_unseen_is_refused_with_what_to_run() {
    let sources = Sources::committed(&[]);
    let wf = sources.wf();
    git(&wf, &["config", "core.logAllRefUpdates", "false"]);
    git(&wf, &["pack-refs", "--all"]);
    std::fs::remove_dir_all(wf.join(".git/logs")).unwrap();
    let said = refused(&wf);
    assert!(said.contains("run git checkout --detach there"), "{said}");
    git(&wf, &["checkout", "-q", "--detach"]);
    assert_eq!(built(&wf).names, head(&wf));
}

#[test]
fn a_copy_of_the_sources_without_git_names_no_commit() {
    let sources = Sources::without_git();
    assert_eq!(built(&sources.wf()).names, "unknown");
}
