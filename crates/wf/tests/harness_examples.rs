#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;

use harness_file::{Command as Run, FILE, HarnessFile, NEWEST_FORMAT, Ready, Remedy, ToldBy};
use serde::Deserialize;
use test_services::command_in_world;

const LISTING: &str = "proposals.txt";

#[derive(Deserialize)]
struct Setup {
    proposals: Vec<Proposal>,
    not_read: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Proposal {
    number: usize,
    file: String,
    command: String,
    directory: String,
    table: String,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for key in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(key);
    }
    let ran = command
        .current_dir(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap()
}

fn checkout(example: &Path, repo: &Path) {
    fs::create_dir(repo).unwrap();
    git(repo, &["init", "-q"]);
    let files = git(
        example,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            ".",
        ],
    );
    for path in files
        .split_terminator('\0')
        .filter(|path| !matches!(*path, FILE | LISTING))
    {
        let to = repo.join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(example.join(path), to).unwrap();
    }
    if example.ends_with("mixed") {
        assert_eq!(
            git(
                repo,
                &["config", "-f", ".gitmodules", "submodule.codec.path"]
            )
            .trim(),
            "codec"
        );
        let module = repo.join("codec");
        git(&module, &["init", "-q"]);
        git(&module, &["add", "package.json"]);
        git(&module, &["commit", "-qm", "codec"]);
    }
    git(repo, &["add", "-f", "."]);
}

fn proposals(world: &Path, repo: &Path) -> Vec<Proposal> {
    let git = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    std::os::unix::fs::symlink(git.canonicalize().unwrap(), world.join("git")).unwrap();
    let ran = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), world)
        .current_dir(repo)
        .env("PATH", world)
        .args(["setup", "--all", "--json"])
        .output()
        .unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let setup: Setup = serde_json::from_slice(&ran.stdout).unwrap();
    assert!(
        setup.not_read.is_empty(),
        "repair the unread files: {:?}",
        setup.not_read
    );
    setup.proposals
}

fn compare(example: &Path, world: &Path, listing: &str) {
    let expected = example.join(LISTING);
    if env::var_os("WF_UPDATE_SNAPSHOTS").is_some() {
        fs::write(&expected, listing).unwrap();
    }
    let held = fs::read_to_string(&expected).unwrap_or_default();
    if held != listing {
        fs::write(world.join("expected"), held).unwrap();
        fs::write(world.join("actual"), listing).unwrap();
        let diff = Command::new("git")
            .current_dir(world)
            .args(["diff", "--no-index", "--no-color", "expected", "actual"])
            .output()
            .unwrap();
        panic!(
            "{} changed. To accept, run WF_UPDATE_SNAPSHOTS=1 cargo test -p wf --test harness_examples and review the diff.\n{}",
            expected.display(),
            String::from_utf8_lossy(&diff.stdout)
        );
    }
}

fn check_file(repo: &Path, proposed: &HarnessFile) -> HarnessFile {
    let text = fs::read_to_string(repo.join(FILE)).unwrap();
    let file = HarnessFile::parse(&text).unwrap();
    assert!(!file.checks.is_empty(), "keep a check in {FILE}");
    assert!(
        !proposed.checks.is_empty(),
        "keep an example that proposes a check"
    );
    for check in &file.checks {
        let offered = proposed
            .checks
            .iter()
            .any(|p| p.runs.command == check.runs.command);
        let reason = text
            .lines()
            .take(check.line - 1)
            .last()
            .and_then(|line| line.strip_prefix("# "))
            .is_some_and(|why| !why.trim().is_empty());
        assert!(
            offered || reason,
            "{FILE}:{}: use a proposed command for {} or explain the difference in a comment just above its table",
            check.line,
            check.name
        );
    }
    for job in &file.jobs {
        assert!(
            proposed
                .jobs
                .iter()
                .any(|p| p.runs.command == job.runs.command),
            "{FILE}: use a proposed job command for {}",
            job.name
        );
    }
    let tracked = git(repo, &["ls-files", "-z"]);
    for glob in &file.globs {
        let matcher = lane::MayChange::new([&glob.pattern]).unwrap();
        assert!(
            tracked
                .split_terminator('\0')
                .any(|path| matcher.allows(path)),
            "{FILE}:{}: replace {:?} with a path that matches a tracked file",
            glob.line,
            glob.pattern
        );
    }
    file
}

fn check_example(name: &str) -> HarnessFile {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/harness-files")
        .join(name);
    let world = tempfile::tempdir().unwrap();
    let repo = world.path().join("repo");
    checkout(&example, &repo);
    let proposed = proposals(world.path(), &repo);
    let listing = proposed
        .iter()
        .map(|p| format!("# {}. From {}\n{}", p.number, p.file, p.table))
        .collect::<Vec<_>>()
        .join("\n");
    compare(&example, world.path(), &listing);
    let mut commands = BTreeSet::new();
    for p in &proposed {
        assert!(
            commands.insert(&p.command),
            "propose {} only once",
            p.command
        );
        if name == "mixed" {
            for other in ["vendor", "codec"] {
                assert!(
                    !Path::new(&p.file).starts_with(other)
                        && !Path::new(&p.directory).starts_with(other),
                    "leave {other} out of setup: {}",
                    p.command
                );
            }
        }
    }
    let tables = HarnessFile::parse(&format!("format = {NEWEST_FORMAT}\n{listing}")).unwrap();
    fs::copy(example.join(FILE), repo.join(FILE)).unwrap();
    check_file(&repo, &tables)
}

fn npm_ready(modules: &str, remedy: &str) -> Ready {
    Ready {
        told_by: ToldBy::Command(Run::Words(vec!["test".into(), "-d".into(), modules.into()])),
        remedy: Remedy::Command(Run::Shell(remedy.into())),
    }
}

#[test]
fn typescript_workspace_with_ci() {
    let ready = npm_ready("node_modules", "npm install");
    for check in check_example("typescript").checks {
        assert_eq!(
            check.ready.as_ref(),
            Some(&ready),
            "use the workspace [ready] table for check.{} so a fresh checkout asks for npm install",
            check.name
        );
    }
}

#[test]
fn python_with_uv() {
    check_example("python");
}

#[test]
fn go_module_with_makefile() {
    check_example("go");
}

#[test]
fn cpp_with_cmake_presets() {
    check_example("cpp");
}

#[test]
fn mixed_with_submodule_and_vendored_code() {
    let web = npm_ready("web/node_modules", "cd ./web && npm install");
    for check in check_example("mixed").checks {
        assert_eq!(
            check.ready.as_ref(),
            (check.name == "web").then_some(&web),
            "put the npm install remedy in [check.web.ready] so only web waits for web/node_modules (checking {})",
            check.name
        );
    }
}
