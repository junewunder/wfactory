use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Step;
use crate::files::read_git;
use crate::test_run::{build::Workspace, in_words, now};

const PASSED_ON: &str = "WF_QUICK_CHECK_PASSED_ON";
const FILE: &str = "xtask-quick-pass.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Judged {
    files: String,
    commit: String,
    by: JudgedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgedBy {
    toolchain: String,
    xtask: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QuickPass {
    on: Judged,
    steps: BTreeSet<String>,
    at: Timestamp,
}

#[derive(Debug)]
pub struct ReliedOn {
    pass: QuickPass,
    on_the_same_commit: bool,
}

pub struct Record {
    file: PathBuf,
}

impl JudgedBy {
    pub fn this_run(root: &Path) -> anyhow::Result<JudgedBy> {
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let toolchain = [
            said_by(root, Command::new(rustc).arg("-vV"))?,
            said_by(root, &mut crate::cargo(root, &["-vV"]))?,
            said_by(root, &mut crate::cargo(root, &["clippy", "-V"]))?,
            said_by(root, &mut crate::cargo(root, &["fmt", "--version"]))?,
            said_by(root, Command::new("python3").arg("--version"))?,
        ]
        .concat();
        let xtask = os::executable().context("cannot tell which xtask runs")?;
        let mut contents = Sha256::new();
        std::fs::File::open(&xtask)
            .and_then(|mut xtask| std::io::copy(&mut xtask, &mut contents))
            .with_context(|| format!("cannot read {}", xtask.display()))?;
        Ok(JudgedBy {
            toolchain,
            xtask: format!("{:x}", contents.finalize()),
        })
    }
}

fn said_by(root: &Path, program: &mut Command) -> anyhow::Result<String> {
    program
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let said = crate::start(program, "install the Rust toolchain and python3")?
        .wait_with_output()
        .context("a program that says its version did not end")?;
    if !said.status.success() {
        bail!("{program:?} does not say its version");
    }
    Ok(String::from_utf8_lossy(&said.stdout).into_owned())
}

impl Judged {
    pub fn now(root: &Path, by: JudgedBy) -> anyhow::Result<Judged> {
        let commit = read_git(root, &["rev-parse", "--verify", "HEAD"])?;
        Ok(Judged {
            files: files_of(root)?,
            commit: String::from_utf8_lossy(&commit).trim().to_owned(),
            by,
        })
    }
}

fn files_of(root: &Path) -> anyhow::Result<String> {
    let apart = tempfile::tempdir()?;
    let index = apart.path().join("index");
    let mut said = String::new();
    for args in [
        &["read-tree", "HEAD"][..],
        &["add", "--all", "."],
        &["write-tree"],
    ] {
        said = said_by(
            root,
            Command::new("git").args(args).env("GIT_INDEX_FILE", &index),
        )?;
    }
    Ok(said.trim().to_owned())
}

impl Record {
    pub fn of(root: &Path) -> anyhow::Result<Record> {
        Ok(Record::in_folder(&Workspace::of(root)?.target_folder))
    }

    fn in_folder(folder: &Path) -> Record {
        Record {
            file: folder.join(FILE),
        }
    }

    pub fn forget(&self) -> anyhow::Result<()> {
        match std::fs::remove_file(&self.file) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error)
                .with_context(|| format!("cannot remove the pass in {}", self.file.display())),
            _ => Ok(()),
        }
    }

    pub fn keep(
        &self,
        before: Judged,
        after: &Judged,
        steps: &[Step],
        at: Timestamp,
    ) -> anyhow::Result<()> {
        if before != *after {
            bail!("the files, the commit or the toolchain changed while the steps ran");
        }
        let pass = QuickPass {
            on: before,
            steps: steps.iter().map(|step| step.name.to_owned()).collect(),
            at,
        };
        let folder = self.file.parent().unwrap_or(Path::new("."));
        let written = tempfile::NamedTempFile::new_in(folder)?;
        serde_json::to_writer(&written, &pass)?;
        written.persist(&self.file)?;
        Ok(())
    }

    pub fn relied_on(&self, told_files: &str, now: &Judged) -> anyhow::Result<ReliedOn> {
        let kept = std::fs::read(&self.file)
            .with_context(|| format!("no quick check left its pass in {}", self.file.display()))?;
        let pass: QuickPass = serde_json::from_slice(&kept)
            .with_context(|| format!("{} holds no pass", self.file.display()))?;
        if now.files != told_files || now.files != pass.on.files {
            bail!("the files are not those it passed on");
        }
        if now.by.toolchain != pass.on.by.toolchain {
            bail!("it ran with another toolchain");
        }
        if now.by.xtask != pass.on.by.xtask {
            bail!("it ran with another build of xtask");
        }
        Ok(ReliedOn {
            on_the_same_commit: now.commit == pass.on.commit,
            pass,
        })
    }
}

impl ReliedOn {
    pub fn covers(&self, step: &Step) -> bool {
        self.pass.steps.contains(step.name) && (self.on_the_same_commit || !step.reads_commits)
    }

    pub fn told(&self) -> String {
        format!(
            "the quick check of {} on commit {}",
            in_words(self.pass.at),
            self.pass.on.commit
        )
    }
}

pub fn run(root: &Path, steps: &[Step]) -> anyhow::Result<()> {
    let record = Record::of(root)?;
    record.forget()?;
    let judged = || Judged::now(root, JudgedBy::this_run(root)?);
    let before = judged();
    crate::run_steps(root, crate::QUICK, steps, None)?;
    let kept = before.and_then(|before| record.keep(before, &judged()?, steps, now()));
    if let Err(why) = kept {
        println!("the pass could not be kept, so a full check runs every step again: {why:#}");
    }
    Ok(())
}

pub fn told_of(root: &Path) -> Option<ReliedOn> {
    counts(root, &std::env::var(PASSED_ON).ok()?)
}

fn counts(root: &Path, told_files: &str) -> Option<ReliedOn> {
    let relied_on = || {
        let now = Judged::now(root, JudgedBy::this_run(root)?)?;
        Record::of(root)?.relied_on(told_files, &now)
    };
    match relied_on() {
        Ok(relied_on) => Some(relied_on),
        Err(why) => {
            println!("every step runs, since the quick check's pass does not count: {why:#}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use super::*;
    use crate::files::tests::git;
    use crate::{CHECK, QUICK, run_steps};

    const RAN: &str = "target/ran";
    const FAILS: &str = "target/fails";

    fn runs(root: &Path, name: &str) -> anyhow::Result<()> {
        let mut ran = File::options()
            .create(true)
            .append(true)
            .open(root.join(RAN))?;
        ran.write_all(format!("{name}\n").as_bytes())?;
        let fails = std::fs::read_to_string(root.join(FAILS)).unwrap_or_default();
        anyhow::ensure!(fails != name, "{name} finds a fault");
        Ok(())
    }

    fn ran_in_any_order(root: &Path) -> Vec<String> {
        let ran = std::fs::read_to_string(root.join(RAN)).unwrap_or_default();
        let mut steps: Vec<String> = ran.lines().map(str::to_owned).collect();
        steps.sort();
        steps
    }

    const STEPS: &[Step] = &[
        Step::reads("lint", |root| runs(root, "lint")),
        Step::reads_commits_too("history", |root| runs(root, "history")),
        Step::tests_without_a_build("bridge", |root| runs(root, "bridge")),
        Step::builds("clippy", |root| runs(root, "clippy")),
        Step::builds("tests", |root| runs(root, "tests")),
    ];
    const EACH_STEP_ONCE: [&str; 5] = ["bridge", "clippy", "history", "lint", "tests"];

    struct Checkout {
        dir: tempfile::TempDir,
        by: JudgedBy,
    }

    impl Checkout {
        fn new() -> Checkout {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::create_dir(root.join("target")).unwrap();
            std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
            std::fs::write(root.join("code"), "first\n").unwrap();
            git(root, &["init", "-q"]).unwrap();
            let checkout = Checkout {
                by: JudgedBy {
                    toolchain: "1.99".into(),
                    xtask: "a build".into(),
                },
                dir,
            };
            checkout.commits();
            checkout
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn commits(&self) {
            for args in [
                &["add", "--all"][..],
                &["commit", "-q", "--allow-empty", "-m", "a commit"],
            ] {
                let author = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
                let unsigned = ["-c", "commit.gpgsign=false"];
                git(self.root(), &[&author[..], &unsigned, args].concat()).unwrap();
            }
        }

        fn judged(&self) -> Judged {
            Judged::now(self.root(), self.by.clone()).unwrap()
        }

        fn record(&self) -> Record {
            Record::in_folder(&self.root().join("target"))
        }

        fn passes_quickly(&self) -> String {
            let quick = &STEPS[..STEPS.len() - 1];
            run_steps(self.root(), QUICK, quick, None).unwrap();
            let judged = self.judged();
            let files = judged.files.clone();
            self.record()
                .keep(judged, &self.judged(), quick, Timestamp::UNIX_EPOCH)
                .unwrap();
            files
        }

        fn is_checked_after(&self, told_files: &str) -> anyhow::Result<()> {
            let relied_on = self.record().relied_on(told_files, &self.judged()).ok();
            run_steps(self.root(), CHECK, STEPS, relied_on.as_ref())
        }

        fn why_not(&self, told_files: &str) -> String {
            let refused = self.record().relied_on(told_files, &self.judged());
            format!("{:#}", refused.unwrap_err())
        }
    }

    #[test]
    fn a_full_check_after_a_quick_pass_runs_only_what_it_left_out() {
        let checkout = Checkout::new();
        let files = checkout.passes_quickly();
        checkout.is_checked_after(&files).unwrap();
        assert_eq!(
            ran_in_any_order(checkout.root()),
            EACH_STEP_ONCE,
            "no step runs twice"
        );
    }

    #[test]
    fn a_quick_check_of_a_workspace_leaves_a_pass_a_full_check_with_the_same_tools_counts() {
        let checkout = Checkout::new();
        let root = checkout.root();
        let manifest = "[package]\nname = \"made\"\nedition = \"2024\"\n[lib]\npath = \"code\"\n";
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
        checkout.commits();
        let quick = &STEPS[..STEPS.len() - 1];
        run(root, quick).unwrap();
        let files = checkout.judged().files;
        let relied_on = counts(root, &files).unwrap();
        assert!(quick.iter().all(|step| relied_on.covers(step)));
        assert!(!relied_on.covers(&STEPS[STEPS.len() - 1]));

        std::fs::write(root.join(FAILS), "clippy").unwrap();
        run(root, quick).unwrap_err();
        assert!(counts(root, &files).is_none(), "a failure ends the pass");
    }

    #[test]
    fn a_failure_in_a_step_the_quick_check_left_out_still_fails_the_full_check() {
        let checkout = Checkout::new();
        let files = checkout.passes_quickly();
        std::fs::write(checkout.root().join(FAILS), "tests").unwrap();
        let failed = checkout.is_checked_after(&files).unwrap_err();
        assert_eq!(failed.to_string(), "tests: tests finds a fault");
    }

    #[test]
    fn the_same_files_at_another_commit_repeat_only_what_reads_commits() {
        let checkout = Checkout::new();
        let files = checkout.passes_quickly();
        checkout.commits();
        std::fs::remove_file(checkout.root().join(RAN)).unwrap();
        checkout.is_checked_after(&files).unwrap();
        assert_eq!(ran_in_any_order(checkout.root()), ["history", "tests"]);
    }

    #[test]
    fn a_changed_file_another_toolchain_or_another_build_makes_every_step_run() {
        type Change = fn(&mut Checkout);
        let table: [(Change, &str); 5] = [
            (
                |checkout| std::fs::write(checkout.root().join("code"), "second\n").unwrap(),
                "the files are not those",
            ),
            (
                |checkout| std::fs::write(checkout.root().join("new"), "untracked\n").unwrap(),
                "the files are not those",
            ),
            (
                |checkout| checkout.by.toolchain = "2.00".into(),
                "another toolchain",
            ),
            (
                |checkout| checkout.by.xtask = "a newer build".into(),
                "another build of xtask",
            ),
            (
                |checkout| checkout.record().forget().unwrap(),
                "no quick check left its pass",
            ),
        ];
        for (change, why) in table {
            let mut checkout = Checkout::new();
            let files = checkout.passes_quickly();
            change(&mut checkout);
            std::fs::remove_file(checkout.root().join(RAN)).unwrap();
            checkout.is_checked_after(&files).unwrap();
            assert_eq!(ran_in_any_order(checkout.root()), EACH_STEP_ONCE, "{why}");
            let refused = checkout.why_not(&files);
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn a_pass_counts_only_for_the_files_the_stack_lander_names() {
        let checkout = Checkout::new();
        checkout.passes_quickly();
        assert!(
            checkout
                .why_not("another tree")
                .contains("the files are not those")
        );
    }

    #[test]
    fn what_changed_while_the_steps_ran_leaves_no_pass() {
        let checkout = Checkout::new();
        let before = checkout.judged();
        std::fs::write(checkout.root().join("code"), "second\n").unwrap();
        let kept = checkout
            .record()
            .keep(before, &checkout.judged(), STEPS, Timestamp::UNIX_EPOCH);
        assert!(kept.unwrap_err().to_string().contains("changed while"));
        assert!(
            checkout
                .why_not(&checkout.judged().files)
                .contains("no quick check")
        );
    }

    #[test]
    fn the_pass_relied_on_is_named_with_its_commit() {
        let checkout = Checkout::new();
        let files = checkout.passes_quickly();
        let judged = checkout.judged();
        let told = checkout.record().relied_on(&files, &judged).unwrap().told();
        assert!(
            told.ends_with(&format!("on commit {}", judged.commit)),
            "{told}"
        );
    }
}
