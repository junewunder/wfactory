#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Command, Output};

use harness_file::HarnessFile;
use serde_json::Value;
use test_services::command_in_world;

const PROGRAMS: &[&str] = &[
    "npm", "npx", "node", "sh", "bash", "make", "just", "cargo", "eslint", "jest", "tsup",
];

struct Repo {
    dir: tempfile::TempDir,
    root: PathBuf,
}

fn package(scripts: &[(&str, &str)]) -> String {
    let scripts: serde_json::Map<String, Value> = scripts
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).into()))
        .collect();
    serde_json::json!({ "scripts": scripts }).to_string()
}

const FOUR: [(&str, &str); 4] = [
    ("lint", "eslint ."),
    ("test", "jest"),
    ("build", "tsup"),
    ("release", "npm publish"),
];

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::create_dir(&root).unwrap();
        let made = Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(made.success());
        let repo = Repo { dir, root };
        for program in PROGRAMS {
            let file = repo.dir.path().join("bin").join(program);
            let called = repo.called();
            let text = format!(
                "#!/bin/sh\necho {program} \"$@\" >> '{}'\n",
                called.display()
            );
            os::write_program(&file, &text).unwrap();
        }
        repo
    }

    fn with(scripts: &[(&str, &str)]) -> Repo {
        let repo = Repo::new();
        repo.write("package.json", &package(scripts));
        repo
    }

    fn called(&self) -> PathBuf {
        self.dir.path().join("called")
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.root.join(name), text).unwrap();
    }

    fn file(&self) -> Option<String> {
        std::fs::read_to_string(self.root.join("wf.toml")).ok()
    }

    fn setup(&self, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        let bin = self.dir.path().join("bin");
        let ran = command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path())
            .arg("setup")
            .args(args)
            .current_dir(&self.root)
            .env("PATH", format!("{}:{path}", bin.display()))
            .output()
            .unwrap();
        assert!(!self.called().exists(), "a command that was found was run");
        assert!(!self.root.join(".wf").exists());
        ran
    }

    fn says(&self, args: &[&str]) -> String {
        let ran = self.setup(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.says(&[&["--json"], args].concat())).unwrap()
    }

    fn proposed(&self) -> Vec<(u64, String, String)> {
        let said = self.json(&[]);
        let proposals = said["proposals"].as_array().unwrap().iter();
        proposals
            .map(|it| {
                let text = |key: &str| it[key].as_str().unwrap().to_owned();
                (it["number"].as_u64().unwrap(), text("as"), text("command"))
            })
            .collect()
    }
}

fn one(number: u64, proposed_as: &str, command: &str) -> (u64, String, String) {
    (number, proposed_as.to_owned(), command.to_owned())
}

#[test]
fn a_lint_and_a_test_are_proposed_as_checks_a_build_as_a_job_and_a_release_is_left_out() {
    let repo = Repo::with(&FOUR);
    assert_eq!(
        repo.proposed(),
        [
            one(1, "check", "npm run lint"),
            one(2, "check", "npm run test"),
            one(3, "job", "npm run build"),
        ]
    );
    let said = repo.says(&[]);
    for expected in [
        "1. check from package.json: it judges the code by its lints (name: lint)\n[check.lint]\ncommand = [\"npm\", \"run\", \"lint\"]\ntime = \"10m\" # a guess\n",
        "3. job from package.json: it builds (name: build)",
        "Left out:\nnpm run release: publishes (tools: npm publish)\n",
        "setup --accept 1,2 writes those",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    assert_eq!(repo.file(), None);
}

#[test]
fn what_was_accepted_or_declined_is_not_proposed_again_and_what_came_later_is() {
    let mut scripts = [&FOUR[..], &[("typecheck", "tsc --noEmit")]].concat();
    let repo = Repo::with(&scripts);
    assert_eq!(repo.proposed().len(), 4);
    let said = repo.says(&["--accept", "1,4"]);
    assert!(said.contains("Declined, and not proposed again"), "{said}");
    let read = HarnessFile::parse(&repo.file().unwrap()).unwrap();
    assert_eq!((read.checks.len(), read.jobs.len()), (1, 1));
    assert_eq!(read.declined, ["npm run typecheck", "npm run test"]);
    assert_eq!(repo.proposed(), []);
    let said = repo.says(&[]);
    assert!(said.contains("Nothing new to propose"), "{said}");

    scripts.push(("lint:css", "stylelint ."));
    repo.write("package.json", &package(&scripts));
    assert_eq!(repo.proposed(), [one(1, "check", "npm run lint:css")]);
    let before = repo.file().unwrap();
    repo.says(&["--accept", "1"]);
    let after = repo.file().unwrap();
    assert!(after.starts_with(&before), "{after}");
    assert!(after.contains("[check.lint-css]"), "{after}");
}

#[test]
fn a_command_the_file_runs_in_words_of_its_own_is_not_proposed() {
    let repo = Repo::with(&FOUR);
    std::fs::create_dir(repo.root.join("web")).unwrap();
    repo.write("web/package.json", &package(&[("lint", "eslint .")]));
    repo.write("pyproject.toml", "[tool.ruff]\n");
    repo.write(
        "wf.toml",
        "format = 1\n[check.all]\ncommand = \"npm run lint -- --quiet && npm test\"\ntime = \"1m\"\n[check.web]\ncommand = \"cd ./web && npm run lint\"\ntime = \"1m\"\n[check.ruff]\ncommand = [\"ruff\", \"check\", \".\"]\ntime = \"1m\"\n",
    );
    assert_eq!(repo.proposed(), [one(1, "job", "npm run build")]);
}

#[test]
fn declining_all_and_a_number_that_is_not_there_write_no_table() {
    let repo = Repo::with(&FOUR);
    let refused = repo.setup(&["--accept", "1,9"]);
    let why = String::from_utf8(refused.stderr).unwrap();
    assert!(
        !refused.status.success() && why.contains("no proposal 9"),
        "{why}"
    );
    assert_eq!(repo.file(), None);
    assert!(!repo.setup(&["--accept", "lint"]).status.success());
    repo.says(&["--accept", "none"]);
    let read = HarnessFile::parse(&repo.file().unwrap()).unwrap();
    assert_eq!((read.checks.len(), read.declined.len()), (0, 3));
    assert_eq!(repo.proposed(), []);
}

#[test]
fn checks_past_the_sixth_are_counted_and_not_declined_until_they_are_shown() {
    let names: Vec<String> = (1..=8).map(|nth| format!("test:{nth}")).collect();
    let scripts: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "jest")).collect();
    let repo = Repo::with(&scripts);
    let said = repo.says(&[]);
    assert!(
        said.contains("Not shown: 2 more checks. --all shows them."),
        "{said}"
    );
    assert_eq!(repo.proposed().len(), 6);
    assert!(!repo.setup(&["--accept", "7"]).status.success());
    let all = repo.says(&["--all"]);
    assert!(
        all.contains("8. check") && all.contains("setup --all --accept 1,2"),
        "{all}"
    );
    repo.says(&["--accept", "1"]);
    let left: Vec<String> = repo.proposed().into_iter().map(|it| it.2).collect();
    assert_eq!(left, ["npm run test:7", "npm run test:8"]);
}

#[test]
fn a_repository_with_nothing_to_propose_hears_what_was_looked_for_and_how_to_begin() {
    let said = Repo::new().says(&[]);
    for expected in [
        "package.json, GNUmakefile, makefile, Makefile, justfile",
        "pyproject.toml",
        "To write a first check",
    ] {
        assert!(said.contains(expected), "{expected}\nis not in\n{said}");
    }
    let (_, example) = said.split_once("change here:\n\n").unwrap();
    assert_eq!(HarnessFile::parse(example).unwrap().checks.len(), 1);
}

#[test]
fn a_file_that_cannot_be_read_is_left_as_it_is_and_its_mistake_told() {
    let repo = Repo::with(&FOUR);
    let broken = "format = 1\n[check.lint]\ntime = 5\n";
    repo.write("wf.toml", broken);
    for args in [&[][..], &["--accept", "1"]] {
        let refused = repo.setup(args);
        let why = String::from_utf8(refused.stderr).unwrap();
        assert!(why.contains("wf.toml:3: check.lint.time"), "{why}");
    }
    assert_eq!(repo.file().as_deref(), Some(broken));
}
