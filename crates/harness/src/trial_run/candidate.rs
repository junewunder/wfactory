use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use experiments::Arm;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use wf::anyhow::{Context, Result, bail, ensure};
use wf::{Value, json};

use crate::chosen_tests::ChosenTests;
use crate::{BINARY, MANIFEST, arm};

const CANDIDATES_DIR: &str = "trial-candidates";
const TREE_DIR: &str = "tree";
const TARGET_DIR: &str = "target";
const COMMIT_SHOWN: usize = 12;
const AT: char = '@';
const WAIT_FOR_ROOM: &str = "8h";
const BUILD_LIMIT: &str = "1h";
const STOP_LIMIT: &str = "1m";
const JOB_TIMED_OUT: i32 = 2;

const READ_BY_THE_EVALUATOR: [&str; 9] = [
    experiments::DIRECTORY,
    cases::CASES_DIR,
    "crates/cases",
    "crates/experiments",
    "crates/harness/src/experiment",
    "crates/harness/src/experiment.rs",
    "crates/harness/src/trial_run",
    "crates/harness/src/trial_run.rs",
    "crates/mining",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateBranch {
    pub branch: String,
    commit: String,
}

pub struct Built {
    pub program: PathBuf,
    build: os::Build,
}

#[derive(Deserialize)]
struct Launched {
    id: i64,
    output: PathBuf,
}

#[derive(Deserialize)]
struct Listed {
    id: i64,
    spec: ListedSpec,
    ending: Option<Value>,
}

#[derive(Deserialize)]
struct ListedSpec {
    dir: PathBuf,
    output: PathBuf,
}

impl CandidateBranch {
    pub fn of(root: &Path, branch: &str) -> Result<CandidateBranch> {
        let remote = lane::Repo::new(root).remote;
        for name in [
            format!("refs/heads/{branch}"),
            format!("refs/remotes/{remote}/{branch}"),
        ] {
            let commit = format!("{name}^{{commit}}");
            let found = ran(root, &["rev-parse", "--verify", "--quiet", &commit])?;
            if found.status.success() {
                return Ok(CandidateBranch {
                    branch: branch.to_owned(),
                    commit: String::from_utf8_lossy(&found.stdout).trim().to_owned(),
                });
            }
        }
        bail!(
            "{} has no branch {branch:?}, its own or of {remote}: name one that git branch --all lists, and fetch it first if only {remote} has it",
            root.display()
        )
    }

    pub fn arm(&self, name: &str, setting: ChosenTests) -> Result<Arm> {
        ensure!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|it| it.is_ascii_alphanumeric() || matches!(it, '-' | '_' | '+')),
            "no arm is called {name:?}: an arm's name holds only letters, digits, -, _ and +"
        );
        let mut whole = json!({ "arm": name, "candidate": self.commit });
        let set = setting.of_a_unit_of_no_half();
        if !set.is_whole() && !arm::names_its_checks(name) {
            whole["checked_by"] = json!(set);
        }
        Ok(Arm {
            name: format!("{name}{AT}{}", self.shown_commit()),
            fingerprint: Sha256::digest(whole.to_string())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        })
    }

    pub fn refuse_what_the_evaluator_reads(&self, root: &Path, sealed: &[String]) -> Result<()> {
        let changed = self.changed_paths(root)?;
        let read: Vec<&str> = changed
            .iter()
            .filter(|path| is_read_by_the_evaluator(path, sealed))
            .map(String::as_str)
            .collect();
        tracing::info!(
            name: "trial.candidate_compared",
            branch = self.branch,
            commit = self.commit,
            changed = changed.len(),
            read_by_the_evaluator = ?read,
            "trial.candidate_compared"
        );
        ensure!(
            read.is_empty(),
            "the branch {} changes what judges a trial, so it could score itself: {}. Take those changes off the branch and land them on their own first",
            self.branch,
            read.join(", ")
        );
        Ok(())
    }

    fn changed_paths(&self, root: &Path) -> Result<Vec<String>> {
        let repo = lane::Repo::new(root);
        let since = repo
            .own_changes_start(&repo.branch, &self.commit)
            .with_context(|| {
                format!(
                    "cannot tell what the branch {} changes against {}",
                    self.branch, repo.branch
                )
            })?;
        let listed = git(
            root,
            &[
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                "--no-relative",
                "--ignore-submodules=none",
                since.trim(),
                &self.commit,
            ],
        )?;
        Ok(listed
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }

    pub fn build(&self, root: &Path, state_dir: &Path) -> Result<Built> {
        let state_dir = state_dir
            .canonicalize()
            .with_context(|| format!("cannot find {}", state_dir.display()))?;
        let at = state_dir.join(CANDIDATES_DIR).join(&self.commit);
        std::fs::create_dir_all(&at).with_context(|| format!("cannot create {}", at.display()))?;
        let _held_until_built = File::open(&at)
            .and_then(|opened| opened.lock().map(|()| opened))
            .with_context(|| format!("cannot lock {}", at.display()))?;
        let program = at.join(BINARY);
        if !program.is_file() {
            self.build_in(root, &state_dir, &at.join(TREE_DIR), &program)
                .with_context(|| {
                    format!(
                        "cannot build the branch {} at {}",
                        self.branch,
                        self.shown_commit()
                    )
                })?;
        }
        Ok(Built {
            build: os::Build::of_file(&program)?,
            program,
        })
    }

    fn build_in(&self, root: &Path, state_dir: &Path, tree: &Path, program: &Path) -> Result<()> {
        let jobs = Jobs { root, state_dir };
        let job = match jobs.left_running_in(tree)? {
            Some(left) => left,
            None => {
                let trees = lane::hold_trees(state_dir)?;
                remove_tree(&trees, root, tree)?;
                self.add_tree(&trees, root, tree)?;
                drop(trees);
                jobs.start_build(tree)?
            }
        };
        tracing::info!(
            name: "trial.candidate_builds",
            branch = self.branch,
            commit = self.commit,
            job = job.id,
            "trial.candidate_builds"
        );
        jobs.wait_for(&job)?;
        let built = tree.join(TARGET_DIR).join("release").join(BINARY);
        std::fs::rename(&built, program).with_context(|| {
            format!(
                "its build left no {}; its output is in {}",
                built.display(),
                job.output.display()
            )
        })?;
        remove_tree(&lane::hold_trees(state_dir)?, root, tree)
    }

    fn add_tree(&self, _trees: &lane::TreesHeld, root: &Path, tree: &Path) -> Result<()> {
        git(
            root,
            &[
                OsStr::new("-c"),
                OsStr::new("core.hooksPath=/dev/null"),
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-q"),
                OsStr::new("--detach"),
                tree.as_os_str(),
                OsStr::new(&self.commit),
            ],
        )
        .map(drop)
    }

    pub fn as_fact(&self, built: &Built) -> Value {
        json!({
            "branch": self.branch,
            "commit": self.commit,
            "factory_build": built.build.hex(),
        })
    }

    fn shown_commit(&self) -> &str {
        self.commit.get(..COMMIT_SHOWN).unwrap_or(&self.commit)
    }
}

pub fn arm_and_commit(name: &str) -> (&str, Option<&str>) {
    name.split_once(AT)
        .map_or((name, None), |(arm, commit)| (arm, Some(commit)))
}

fn is_read_by_the_evaluator(path: &str, sealed: &[String]) -> bool {
    READ_BY_THE_EVALUATOR
        .into_iter()
        .chain(sealed.iter().map(String::as_str))
        .any(|read| {
            Path::new(path).starts_with(read) || Path::new(read).starts_with(Path::new(path))
        })
}

fn remove_tree(_trees: &lane::TreesHeld, root: &Path, tree: &Path) -> Result<()> {
    if tree.exists() {
        std::fs::remove_dir_all(tree)
            .with_context(|| format!("cannot remove {}: remove it", tree.display()))?;
    }
    git(root, &["worktree", "prune"]).map(drop)
}

struct Jobs<'a> {
    root: &'a Path,
    state_dir: &'a Path,
}

impl Jobs<'_> {
    fn left_running_in(&self, tree: &Path) -> Result<Option<Launched>> {
        if !self.state_dir.join(wf::DATABASE_FILE).try_exists()? {
            return Ok(None);
        }
        let listed: Vec<Listed> = self.answer(&["job", "list"])?;
        Ok(listed
            .into_iter()
            .rfind(|job| job.ending.is_none() && job.spec.dir == tree)
            .map(|job| Launched {
                id: job.id,
                output: job.spec.output,
            }))
    }

    fn start_build(&self, tree: &Path) -> Result<Launched> {
        let tree = tree
            .to_str()
            .with_context(|| format!("{} is not UTF-8", tree.display()))?;
        self.answer(&[
            "job",
            "start",
            "--dir",
            tree,
            "--wait",
            WAIT_FOR_ROOM,
            "--",
            "cargo",
            "build",
            "--release",
            "--locked",
            "--manifest-path",
            MANIFEST,
            "--bin",
            BINARY,
            "--target-dir",
            TARGET_DIR,
        ])
    }

    fn wait_for(&self, job: &Launched) -> Result<()> {
        let id = job.id.to_string();
        let output = self.ran(&["job", "wait", &id, "--timeout", BUILD_LIMIT])?;
        if output.status.success() {
            return Ok(());
        }
        let ended = if output.status.code() == Some(JOB_TIMED_OUT) {
            self.ran(&["job", "stop", &id, "--note", "past its time limit"])?;
            self.ran(&["job", "wait", &id, "--timeout", STOP_LIMIT])?;
            format!("was stopped after {BUILD_LIMIT}")
        } else {
            format!("failed: {}", said_by(&output))
        };
        bail!(
            "its build {ended}; its output is in {}",
            job.output.display()
        )
    }

    fn answer<T: DeserializeOwned>(&self, args: &[&str]) -> Result<T> {
        let output = self.ran(&[&["--json"], args].concat())?;
        ensure!(
            output.status.success(),
            "{} failed: {}",
            args.join(" "),
            said_by(&output)
        );
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("cannot read the answer to {}", args.join(" ")))
    }

    fn ran(&self, args: &[&str]) -> Result<Output> {
        Command::new(os::executable()?)
            .args(args)
            .current_dir(self.root)
            .env(lane::WF_STATE_DIR, self.state_dir)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("cannot run {}", args.join(" ")))
    }
}

fn said_by(output: &Output) -> String {
    let said = match output.stderr.is_empty() {
        true => &output.stdout,
        false => &output.stderr,
    };
    String::from_utf8_lossy(said).trim().to_owned()
}

fn git<A: AsRef<OsStr>>(dir: &Path, args: &[A]) -> Result<Vec<u8>> {
    let output = ran(dir, args)?;
    ensure!(
        output.status.success(),
        "git {} in {} failed: {}",
        args.iter()
            .map(|arg| arg.as_ref().to_string_lossy())
            .collect::<Vec<_>>()
            .join(" "),
        dir.display(),
        said_by(&output)
    );
    Ok(output.stdout)
}

fn ran<A: AsRef<OsStr>>(dir: &Path, args: &[A]) -> Result<Output> {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git in {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_source_the_evaluator_is_built_from_is_where_the_list_says() {
        let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for source in READ_BY_THE_EVALUATOR
            .iter()
            .filter(|path| path.starts_with("crates/"))
        {
            assert!(
                top.join(source).exists(),
                "{source} moved: correct READ_BY_THE_EVALUATOR, or a candidate may change what judges it"
            );
        }
    }

    #[test]
    fn a_path_is_the_evaluators_when_it_is_under_or_above_one_it_reads() {
        let sealed = [String::from("crates/lane/tests/work.rs")];
        for read in [
            "experiments/E-001.toml",
            "cases/greet.toml",
            "crates/experiments/src/comparison.rs",
            "crates/harness/src/trial_run/candidate.rs",
            "crates/mining/src/count.rs",
            "crates/lane/tests/work.rs",
            "cases",
            "crates",
        ] {
            assert!(is_read_by_the_evaluator(read, &sealed), "{read}");
        }
        for free in [
            "crates/lane/src/work.rs",
            "crates/lane/tests/wait.rs",
            "crates/harness/src/trial.rs",
            "crates/cases_more/src/lib.rs",
            "docs/cases",
        ] {
            assert!(!is_read_by_the_evaluator(free, &sealed), "{free}");
        }
    }

    #[test]
    fn a_candidates_arm_is_never_the_running_builds_and_moves_with_its_commit() {
        let at = |commit: &str| CandidateBranch {
            branch: String::from("made-up"),
            commit: commit.repeat(40),
        };
        let arm = |commit, name| at(commit).arm(name, ChosenTests::Off).unwrap();
        assert_eq!(arm("a", "current").name, "current@aaaaaaaaaaaa");
        assert_eq!(
            arm_and_commit(&arm("a", "current").name),
            ("current", Some("aaaaaaaaaaaa"))
        );
        assert_eq!(arm_and_commit("current"), ("current", None));
        assert_eq!(arm("a", "current"), arm("a", "current"));
        assert_ne!(
            arm("a", "current").fingerprint,
            arm("b", "current").fingerprint
        );
        let changes_with_the_setting = |name: &str| {
            let under = |setting| at("a").arm(name, setting).unwrap();
            under(ChosenTests::EveryUnit) != under(ChosenTests::Off)
        };
        assert!(changes_with_the_setting("current"));
        assert!(!changes_with_the_setting("current+chosen-tests"));
        assert!(!changes_with_the_setting("current+whole-check"));
        for name in ["", "../up", "current@a", "a b"] {
            assert!(at("a").arm(name, ChosenTests::Off).is_err(), "{name:?}");
        }
    }
}
