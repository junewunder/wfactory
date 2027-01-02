use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

use anyhow::{Context, bail};
use jiff::Timestamp;
use jobs::{Job, Jobs, Request};
use machines::Machine;
use serde::{Deserialize, Serialize};

use super::pins::{held_more_than_once, locked_from, with_pins_moved};
use super::queued::{AlreadyOpen, Broken, Queue, Queued};
use super::{ASKING_LIMIT, History, WHOLE};
use crate::changes::Change;
use crate::checks::{resolve, short};
use crate::install::Install;
use crate::job::{Asking, JOBS_DIR, OWNER_ACTOR, job_env, start_when_room};
use crate::job_run;
use crate::output::{Output, Render};
use crate::wf_source::{MANIFEST_NAME, Manifests, PACKAGE, Source, crates_used};

pub(crate) const UPDATES_DIR: &str = "update";
pub(crate) const BRANCHES: &str = "wf-update/";
pub(crate) const TREE: &str = "tree";
const TARGET: &str = "target";
const LOCK_FILE: &str = "Cargo.lock";
const WHOLE_ID: std::ops::RangeInclusive<usize> = 40..=64;
pub(super) const CARGOS_OWN_FOLDERS: [&str; 2] = ["CARGO_HOME", "RUSTUP_HOME"];
const TARGET_DIR_ENV: &str = "CARGO_TARGET_DIR";
const TOOLCHAIN_OF_THE_OPERATORS_CHECKOUT: &str = "RUSTUP_TOOLCHAIN";

#[derive(Debug, Clone, Copy, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[strum(to_string = "updating the lock file")]
    LockFile,
    #[strum(to_string = "the build")]
    Build,
    #[strum(to_string = "the harness crate's own tests")]
    Tests,
}

#[derive(Debug, Serialize)]
#[serde(tag = "known", rename_all = "snake_case")]
pub enum Notes {
    Between {
        after: u32,
        latest: u32,
        notes: Vec<Change>,
    },
    CannotTell {
        why: String,
    },
}

impl Notes {
    pub(super) fn in_words(&self, from: &str, to: &str) -> String {
        match self {
            Notes::CannotTell { why } => format!(
                "Which change notes lie between wf {} and {} cannot be told: {why}\n",
                short(from),
                short(to)
            ),
            Notes::Between { after, notes, .. } if notes.is_empty() => format!(
                "wf {} has no change note after {after}, the latest of wf {}.\n",
                short(to),
                short(from)
            ),
            Notes::Between { notes, .. } => Change::all_in_words(notes),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Move {
    pub(super) repository: String,
    pub(super) from: String,
    pub(super) to: String,
    base: String,
    pub(super) notes: Notes,
}

impl Move {
    pub(super) fn aim(&self) -> String {
        if self.from == self.to {
            format!("pin every crate of wf at {} alike", short(&self.to))
        } else {
            format!("move wf from {} to {}", short(&self.from), short(&self.to))
        }
    }

    pub(super) fn title(&self) -> String {
        format!("Update the harness: {}", self.aim())
    }

    pub(super) fn message(&self, made: &str) -> String {
        let notes = match &self.notes {
            Notes::Between {
                after,
                latest,
                notes,
            } if !notes.is_empty() => {
                format!("\n\nChange notes after {after}, up to {latest}, apply.")
            }
            Notes::Between { .. } | Notes::CannotTell { .. } => String::new(),
        };
        format!("{}\n\n{made}{notes}", self.title())
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Outcome {
    NothingToMove {
        manifest: String,
        revision: String,
    },
    Committed {
        #[serde(flatten)]
        moved: Move,
        branch: String,
        commit: String,
        files: Vec<PathBuf>,
        land: String,
        #[serde(skip)]
        after: &'static str,
        then: String,
    },
    Failed {
        #[serde(flatten)]
        moved: Move,
        branch: String,
        step: Step,
        why: String,
        errors: String,
        output: Option<PathBuf>,
        #[serde(skip_serializing_if = "Option::is_none")]
        not_queued: Option<&'static str>,
        work_tree: PathBuf,
        remove: String,
    },
    Queued(Queued),
    AlreadyOpen(AlreadyOpen),
}

impl Outcome {
    pub fn failed(&self) -> bool {
        matches!(self, Outcome::Failed { .. })
    }
}

impl Render for Outcome {
    fn human(&self) -> String {
        match self {
            Outcome::NothingToMove { manifest, revision } => format!(
                "nothing to move: {manifest} already builds with wf {}",
                short(revision)
            ),
            Outcome::Committed {
                moved,
                branch,
                commit,
                files,
                land,
                after,
                then,
            } => {
                let files: Vec<String> = files
                    .iter()
                    .map(|file| file.display().to_string())
                    .collect();
                format!(
                    "{}\nwf {} builds and passes the harness crate's own tests. Commit {} on branch {}, made from {}, changes {} to {}.\nNothing was pushed and no run was moved. To land it:\n  {land}\n{after}Once it has landed, this moves an open run:\n  {then}\n",
                    moved.notes.in_words(&moved.from, &moved.to),
                    short(&moved.to),
                    short(commit),
                    branch,
                    short(&moved.base),
                    files.join(", "),
                    moved.aim(),
                )
            }
            Outcome::Failed {
                moved,
                branch,
                step,
                why,
                errors,
                output,
                not_queued,
                work_tree,
                remove,
            } => {
                let output = output
                    .as_ref()
                    .map(|output| format!("The full output is {}.\n", output.display()))
                    .unwrap_or_default();
                let not_queued = not_queued
                    .map(|why| format!("No unit was added: {why}.\n"))
                    .unwrap_or_default();
                format!(
                    "{}\nThe update to {} failed at {step}: {why}\n{}\n{output}{not_queued}Nothing was committed. The work tree, on branch {}, is left with the change in it, to mend and commit there:\n  {}\nTo give it up:\n  {remove}\n",
                    moved.notes.in_words(&moved.from, &moved.to),
                    moved.aim(),
                    errors.trim_end(),
                    branch,
                    work_tree.display(),
                )
            }
            Outcome::Queued(queued) => queued.human(),
            Outcome::AlreadyOpen(open) => open.human(),
        }
    }
}

#[derive(Serialize)]
struct Doing(String);

impl Render for Doing {
    fn human(&self) -> String {
        self.0.clone()
    }
}

fn say(what: String) -> anyhow::Result<()> {
    Output::ASIDE.show(&Doing(what))
}

pub(super) struct Failure {
    pub(super) step: Step,
    pub(super) why: String,
    pub(super) errors: String,
    pub(super) output: Option<PathBuf>,
    not_for_a_session: Option<&'static str>,
}

enum Ended {
    Passed,
    Failed(Failure),
}

#[derive(Debug, thiserror::Error)]
#[error("interrupted by signal {0}")]
pub struct Interrupted(pub i32);

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Member>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Member {
    name: String,
    manifest_path: PathBuf,
}

pub(super) struct WorkTree {
    pub(super) folder: PathBuf,
    pub(super) tree: PathBuf,
    branch: String,
}

impl WorkTree {
    fn removed_by(&self) -> String {
        let quoted = |path: &Path| lane::shell_join(&[path.display().to_string()]);
        format!(
            "git worktree remove --force {} && git branch -D {} && rm -rf {}",
            quoted(&self.tree),
            self.branch,
            quoted(&self.folder)
        )
    }
}

pub struct Moving<'a> {
    pub commits: &'a lane::Commits,
    pub install: &'a Install,
    pub branch: &'a str,
    pub root: &'a Path,
    pub state_dir: &'a Path,
    pub queue: Option<Queue<'a>>,
    pub ended_by: &'a Receiver<i32>,
    pub clock: &'a dyn Fn() -> Timestamp,
}

impl Moving<'_> {
    fn git(&self) -> lane::Git<'static> {
        lane::Git::limited_to(ASKING_LIMIT)
    }

    fn has_no_remote(&self) -> anyhow::Result<bool> {
        Ok(self.git().run(self.root, &["remote"])?.trim().is_empty())
    }

    fn base(&self) -> anyhow::Result<String> {
        let remote = &self.install.remote;
        if self.has_no_remote()? {
            let local = format!("refs/heads/{}", self.branch);
            return resolve(self.root, &local)?.with_context(|| {
                format!(
                    "{} has no remote and no branch {}, so there is no branch of the factory to start from",
                    self.root.display(),
                    self.branch
                )
            });
        }
        self.git().run(self.root, &["fetch", "-q", remote])?;
        let tracking = format!("refs/remotes/{remote}/{}", self.branch);
        resolve(self.root, &tracking)?.with_context(|| {
            format!(
                "{} has no {tracking} after a fetch, so there is no branch of the factory to start from",
                self.root.display()
            )
        })
    }

    fn landing(&self, work: &WorkTree) -> anyhow::Result<(String, &'static str, String)> {
        let name = &self.install.name;
        if self.has_no_remote()? {
            return Ok((
                format!(
                    "git switch {} && git merge --ff-only {}",
                    self.branch, work.branch
                ),
                "",
                format!("{name} up"),
            ));
        }
        let remote = &self.install.remote;
        Ok((
            format!("git push {remote} {}", work.branch),
            "Then open a pull request from it, or land it as this repository does. ",
            format!("git pull --ff-only {remote} {} && {name} up", self.branch),
        ))
    }

    pub fn to(&self, asked: Option<&str>, jobs: &mut Jobs<'_>) -> anyhow::Result<Outcome> {
        let manifest = &self.install.manifest;
        let base = self.base()?;
        let manifests = crate::asked_for::manifests_at(self.root, &base, ASKING_LIMIT)?;
        let pin = match Source::read(&manifests, manifest)? {
            Source::Commit(pin) => pin,
            Source::Folder(folder) => bail!(
                "there is no pin to move: {manifest} builds wf from the folder {folder}, so it moves with this repository"
            ),
        };
        say(format!("reading the history of {}", pin.repository))?;
        let history = History::cloned(&pin.repository, &WHOLE)?;
        let to = history
            .commit(asked.unwrap_or("HEAD"))?
            .with_context(|| match asked {
                Some(asked) => format!(
                    "{asked:?} names no commit of {}: give --to a commit's id, a tag or a branch there",
                    pin.repository
                ),
                None => format!("the default branch of {} is empty", pin.repository),
            })?;
        if let Some(queue) = &self.queue
            && let Some(open) = queue.open(self, &to, asked.is_none())?
        {
            return Ok(Outcome::AlreadyOpen(open));
        }
        let from = history.commit(&pin.revision)?;
        let work = self.work_tree_for(&to, &base)?;
        let moved = Move {
            notes: history.notes_between(from.as_deref(), &to),
            from: from.unwrap_or(pin.revision),
            repository: pin.repository,
            to,
            base,
        };
        self.moved_in(&work, moved, asked.is_none(), jobs)
        .with_context(|| {
            format!(
                "the update did not finish, and its work tree {} is left on branch {}; to give it up: {}",
                work.tree.display(),
                work.branch,
                work.removed_by()
            )
        })
    }

    fn work_tree_for(&self, to: &str, base: &str) -> anyhow::Result<WorkTree> {
        let folder = std::path::absolute(self.state_dir)?
            .join(UPDATES_DIR)
            .join(short(to));
        let git = self.git();
        let branch = format!("{BRANCHES}{}", short(to));
        let trees = lane::hold_trees(self.state_dir)?;
        git.run(self.root, &["worktree", "prune"])?;
        let is_a_branch = resolve(self.root, &format!("refs/heads/{branch}"))?.is_some();
        if folder.join(TREE).exists() {
            let work = WorkTree {
                tree: folder.join(TREE),
                folder,
                branch,
            };
            bail!(
                "an earlier update to wf {} left its work tree {}: finish it there, or give it up and run update again: {}",
                short(to),
                work.tree.display(),
                work.removed_by()
            );
        }
        if is_a_branch {
            bail!(
                "branch {branch} is there from an earlier update to wf {}: land it, or remove it with git branch -D {branch} and run update again",
                short(to)
            );
        }
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
        let folder = folder.canonicalize()?;
        let tree = folder.join(TREE);
        let shown = tree.to_string_lossy();
        git.run(
            self.root,
            &["worktree", "add", "-q", "-b", &branch, &shown, base],
        )?;
        drop(trees);
        Ok(WorkTree {
            folder,
            tree,
            branch,
        })
    }

    fn moved_in(
        &self,
        work: &WorkTree,
        moved: Move,
        to_the_newest: bool,
        jobs: &mut Jobs<'_>,
    ) -> anyhow::Result<Outcome> {
        let tree = &work.tree;
        let env = cargos_env(&work.folder.join(TARGET));
        let workspace = self.workspace(tree, &env)?;
        let mut manifests = BTreeMap::new();
        for manifest in self.manifests(tree, &workspace)? {
            let path = tree.join(&manifest);
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            manifests.insert(manifest, text);
        }
        let mut files = Vec::new();
        for (manifest, changed) in with_pins_moved(&manifests, &moved.repository, &moved.to)? {
            let path = tree.join(&manifest);
            std::fs::write(&path, changed)
                .with_context(|| format!("cannot write {}", path.display()))?;
            files.push(manifest);
        }
        if files.is_empty() {
            self.remove_with_its_branch(work)?;
            return Ok(Outcome::NothingToMove {
                manifest: self.install.manifest.clone(),
                revision: moved.to,
            });
        }
        let ended = self.checked(tree, &env, &workspace, &moved, jobs)?;
        files.push(within(tree, &workspace.workspace_root.join(LOCK_FILE))?);
        if let Ended::Failed(failure) = ended {
            let not_queued = match &self.queue {
                Some(queue) if failure.not_for_a_session.is_none() => {
                    let message = queue.message(self, &moved, &failure);
                    let commit = self.commit(tree, &self.tracked(tree, &files)?, &message)?;
                    let package = self.package(tree, &workspace)?;
                    let broken = Broken {
                        moved,
                        failure,
                        commit,
                        checked_with: self.checks(package).map(|(_, command)| command),
                    };
                    let ended = queue.add(self, work, broken, to_the_newest)?;
                    self.tidied(|| self.remove_with_its_branch(work))?;
                    return Ok(ended);
                }
                Some(_) => failure.not_for_a_session,
                None => None,
            };
            return Ok(Outcome::Failed {
                moved,
                branch: work.branch.clone(),
                not_queued,
                step: failure.step,
                why: failure.why,
                errors: failure.errors,
                output: failure.output,
                work_tree: tree.clone(),
                remove: work.removed_by(),
            });
        }
        let files = self.tracked(tree, &files)?;
        let message = moved.message(&format!(
            "Made by {} update, after the build and the harness crate's own tests passed.",
            self.install.name
        ));
        let commit = self.commit(tree, &files, &message)?;
        self.tidied(|| self.remove(work))?;
        let (land, after, then) = self.landing(work)?;
        Ok(Outcome::Committed {
            branch: work.branch.clone(),
            commit,
            files,
            land,
            after,
            then,
            moved,
        })
    }

    fn workspace(&self, tree: &Path, env: &[(String, String)]) -> anyhow::Result<Metadata> {
        let ran = cargo(
            tree,
            env,
            &[
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--manifest-path",
                &self.install.manifest,
            ],
        )?;
        if !ran.status.success() {
            bail!(
                "cargo metadata does not read {}: {}",
                self.install.manifest,
                String::from_utf8_lossy(&ran.stderr).trim()
            );
        }
        serde_json::from_slice(&ran.stdout).context("cannot read what cargo metadata printed")
    }

    fn manifests(&self, tree: &Path, workspace: &Metadata) -> anyhow::Result<BTreeSet<PathBuf>> {
        let members = workspace
            .packages
            .iter()
            .map(|member| member.manifest_path.clone())
            .chain([workspace.workspace_root.join(MANIFEST_NAME)])
            .map(|manifest| within(tree, &manifest));
        let built_from_folders = crates_used(&Manifests::InCheckout(tree), &self.install.manifest)?
            .into_iter()
            .map(|folder| Ok(folder.join(MANIFEST_NAME)));
        members.chain(built_from_folders).collect()
    }

    fn checked(
        &self,
        tree: &Path,
        env: &[(String, String)],
        workspace: &Metadata,
        moved: &Move,
        jobs: &mut Jobs<'_>,
    ) -> anyhow::Result<Ended> {
        let manifest = &self.install.manifest;
        say(format!("locking wf {}", short(&moved.to)))?;
        let failed = |why: String, errors: String| {
            Ok(Ended::Failed(Failure {
                step: Step::LockFile,
                why,
                errors,
                output: None,
                not_for_a_session: Some(
                    "only a build or a test that failed becomes one, and this update stopped before the build",
                ),
            }))
        };
        let only_what_moved = ["update", "--workspace", "--manifest-path", manifest];
        let ran = cargo(tree, env, &only_what_moved)?;
        if !ran.status.success() {
            return failed(
                format!("cargo {} failed", only_what_moved.join(" ")),
                String::from_utf8_lossy(&ran.stderr).into_owned(),
            );
        }
        let locked = locked_from(&workspace.workspace_root.join(LOCK_FILE), &moved.repository)?;
        let elsewhere: Vec<String> = locked
            .iter()
            .filter(|locked| !locked.is_at(&moved.to))
            .map(|locked| format!("{} at {}", locked.package, short(&locked.revision)))
            .collect();
        if !elsewhere.is_empty() {
            return failed(
                format!(
                    "the lock file still has packages of {} at another commit, so the harness would hold two copies of the library",
                    moved.repository
                ),
                format!(
                    "{}\nAnother dependency asks for them: cargo tree --invert PACKAGE names it.",
                    elsewhere.join("\n")
                ),
            );
        }
        let copies: Vec<String> = held_more_than_once(&locked)
            .into_iter()
            .map(|locked| format!("{} from {}", locked.package, locked.source()))
            .collect();
        if !copies.is_empty() {
            return failed(
                format!(
                    "the lock file has packages of {} from more than one source, so the harness would hold two copies of the library",
                    moved.repository
                ),
                format!(
                    "{}\nAll are at {}, but cargo builds one copy for each way the address or the revision is written. The manifests here write rev = \"{}\", so another dependency writes it differently, or an address here has a sign-in that another lacks: cargo tree --invert PACKAGE names what asks for each.",
                    copies.join("\n"),
                    short(&moved.to),
                    moved.to
                ),
            );
        }
        if !locked.iter().any(|locked| locked.package == PACKAGE) {
            return failed(
                format!("the lock file has no {PACKAGE} from {}", moved.repository),
                String::from("Something, such as a [patch] table, puts another in its place."),
            );
        }
        for (step, command) in self.checks(self.package(tree, workspace)?) {
            if let Ended::Failed(failure) = self.ran(step, command, tree, env, jobs)? {
                return Ok(Ended::Failed(failure));
            }
        }
        Ok(Ended::Passed)
    }

    fn package<'w>(&self, tree: &Path, workspace: &'w Metadata) -> anyhow::Result<&'w Member> {
        let own = tree.join(&self.install.manifest);
        workspace
            .packages
            .iter()
            .find(|member| member.manifest_path == own)
            .with_context(|| format!("{} is the manifest of no package", self.install.manifest))
    }

    fn checks(&self, package: &Member) -> [(Step, Vec<String>); 2] {
        let manifest = &self.install.manifest;
        let test = ["cargo", "test", "--manifest-path", manifest, "-p"]
            .map(String::from)
            .to_vec();
        [
            (Step::Build, self.install.build_words()),
            (Step::Tests, [test, vec![package.name.clone()]].concat()),
        ]
        .map(|(step, words)| (step, [words, vec![String::from("--locked")]].concat()))
    }

    fn ran(
        &self,
        step: Step,
        command: Vec<String>,
        tree: &Path,
        env: &[(String, String)],
        jobs: &mut Jobs<'_>,
    ) -> anyhow::Result<Ended> {
        let shown = command.join(" ");
        let output_dir = std::path::absolute(self.state_dir.join(JOBS_DIR))?;
        std::fs::create_dir_all(&output_dir)
            .with_context(|| format!("cannot create {}", output_dir.display()))?;
        let request = Request {
            command,
            dir: tree.to_owned(),
            env: job_env(env),
            output_dir,
            memory_max: None,
            memory_needed: Some(job_run::first_run_need(&jobs::job_runner()?.memory_total())),
            slots: Vec::new(),
            merge_check: false,
            stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
            time_limit: None,
            tag: None,
            sandbox: None,
        };
        let asking = Asking {
            patience: job_run::PATIENCE,
            poll: jobs::DEFAULT_ROOM_POLL,
            ended_by: self.ended_by,
            before_each_try: &|| {},
        };
        let mut job = start_when_room(jobs, &request, &asking, (self.clock)(), self.clock)?
            .map_err(Interrupted)?;
        say(format!(
            "{shown}\n  job {}, output: {}",
            job.id,
            job.spec.output.display()
        ))?;
        while !job.state.is_final() {
            job = self.looked_at_again(&job, jobs)?;
        }
        let why = match &job.ending {
            Some(ending) if ending.succeeded() => return Ok(Ended::Passed),
            Some(ending) => format!("{shown} ended with {}", ending.ended),
            None => format!("{shown} ended with no ending recorded"),
        };
        Ok(Ended::Failed(Failure {
            step,
            why,
            errors: lane::output_of_a_failure(&job.spec.output)?,
            output: Some(job.spec.output),
            not_for_a_session: match job.ending.map(|ending| ending.ended) {
                Some(jobs::Ended::Exited { .. }) => None,
                _ => Some(
                    "the command was cut off before it could say what is wrong, so there is nothing for a session to mend: give the work tree up as below and run update --queue again",
                ),
            },
        }))
    }

    fn looked_at_again(&self, job: &Job, jobs: &mut Jobs<'_>) -> anyhow::Result<Job> {
        match self.ended_by.recv_timeout(job_run::POLL.unsigned_abs()) {
            Err(RecvTimeoutError::Timeout) => Ok(jobs.observe(job.id, (self.clock)())?),
            Ok(signal) => {
                let interrupted = Interrupted(signal);
                jobs.stop(
                    job.id,
                    OWNER_ACTOR,
                    &interrupted.to_string(),
                    (self.clock)(),
                )?;
                Err(interrupted.into())
            }
            Err(RecvTimeoutError::Disconnected) => bail!(
                "the watch for signals that end the update stopped, and job {} runs on",
                job.id
            ),
        }
    }

    fn tracked(&self, tree: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
        let names: Vec<_> = files.iter().map(|file| file.to_string_lossy()).collect();
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z", "--"];
        args.extend(names.iter().map(AsRef::as_ref));
        Ok(self
            .git()
            .run(tree, &args)?
            .split_terminator('\0')
            .map(PathBuf::from)
            .collect())
    }

    fn commit(&self, tree: &Path, files: &[PathBuf], message: &str) -> anyhow::Result<String> {
        let names: Vec<_> = files.iter().map(|file| file.to_string_lossy()).collect();
        let mut add = vec!["--literal-pathspecs", "add", "--"];
        add.extend(names.iter().map(AsRef::as_ref));
        let git = self.git();
        git.run(tree, &add)?;
        git.with_commits(self.commits)
            .commit_staged(tree, message)?;
        Ok(git.head(tree)?)
    }

    fn tidied(&self, tidy: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
        let Err(why) = tidy() else {
            return Ok(());
        };
        tracing::warn!(name: "update.tree_kept", why = format!("{why:#}"), "update.tree_kept");
        say(format!(
            "the work tree is no longer needed and could not be removed: {why:#}"
        ))
    }

    fn remove_with_its_branch(&self, work: &WorkTree) -> anyhow::Result<()> {
        self.remove(work)?;
        self.git()
            .run(self.root, &["branch", "-q", "-D", &work.branch])?;
        Ok(())
    }

    fn remove(&self, work: &WorkTree) -> anyhow::Result<()> {
        let trees = lane::hold_trees(self.state_dir)?;
        let shown = work.tree.to_string_lossy();
        self.git()
            .run(self.root, &["worktree", "remove", "--force", &shown])?;
        drop(trees);
        std::fs::remove_dir_all(&work.folder)
            .with_context(|| format!("cannot remove {}", work.folder.display()))
    }
}

fn within(tree: &Path, path: &Path) -> anyhow::Result<PathBuf> {
    path.strip_prefix(tree)
        .map(Path::to_owned)
        .with_context(|| {
            format!(
                "cargo builds the harness with {}, which is outside its repository, so no commit here can move it",
                path.display()
            )
        })
}

fn cargos_env(target: &Path) -> Vec<(String, String)> {
    CARGOS_OWN_FOLDERS
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), std::env::var(name).ok()?)))
        .chain([(
            String::from(TARGET_DIR_ENV),
            target.to_string_lossy().into_owned(),
        )])
        .collect()
}

fn cargo(
    tree: &Path,
    env: &[(String, String)],
    args: &[&str],
) -> anyhow::Result<std::process::Output> {
    Command::new("cargo")
        .args(args)
        .current_dir(tree)
        .env_remove(TOOLCHAIN_OF_THE_OPERATORS_CHECKOUT)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .output()
        .context("cannot run cargo")
}

impl History {
    pub(super) fn commit(&self, revision: &str) -> anyhow::Result<Option<String>> {
        let repository = self.repository();
        let found = resolve(&repository, revision)?;
        let is_a_whole_id = WHOLE_ID.contains(&revision.len())
            && revision.bytes().all(|byte| byte.is_ascii_hexdigit());
        if found.is_some() || !is_a_whole_id {
            return Ok(found);
        }
        let fetched = self.git.ran(
            &repository,
            &["fetch", "-q", "--no-tags", "origin", revision],
        )?;
        if fetched.code != Some(0) {
            return Ok(None);
        }
        resolve(&repository, revision)
    }

    fn notes_between(&self, from: Option<&str>, to: &str) -> Notes {
        let told = || -> anyhow::Result<Notes> {
            let from = from.context("wf's repository no longer holds the pinned commit")?;
            let after = self
                .note_files(from)?
                .iter()
                .filter_map(|(name, _)| change_notes::number_in(name))
                .max()
                .unwrap_or(0);
            let files = self.note_texts(to)?;
            let notes = change_notes::read(&files)?;
            Ok(Notes::Between {
                after,
                latest: notes.last().map_or(0, |note| note.number),
                notes: Change::all_after(&notes, after),
            })
        };
        told().unwrap_or_else(|why| Notes::CannotTell {
            why: format!("{why:#}"),
        })
    }

    fn note_files(&self, revision: &str) -> anyhow::Result<Vec<(String, String)>> {
        let folder = format!("{revision}:{}", change_notes::DIRECTORY);
        let repository = self.repository();
        let has_notes = self.git.ran(&repository, &["cat-file", "-e", &folder])?;
        if has_notes.code != Some(0) {
            return Ok(Vec::new());
        }
        let listed = self.git.run(&repository, &["ls-tree", "-z", &folder])?;
        Ok(listed
            .split_terminator('\0')
            .filter_map(|entry| {
                let (about, name) = entry.split_once('\t')?;
                let object = about.split_once(" blob ")?.1;
                (!name.starts_with('.')).then(|| (name.to_owned(), object.to_owned()))
            })
            .collect())
    }

    fn note_texts(&self, revision: &str) -> anyhow::Result<Vec<change_notes::File>> {
        let (names, objects): (Vec<String>, Vec<String>) =
            self.note_files(revision)?.into_iter().unzip();
        let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
        let mut files = Vec::new();
        let repository = self.repository();
        self.git
            .each_blob::<anyhow::Error>(&repository, &[], &objects, |at, blob| {
                let mut text = String::new();
                blob.read_to_string(&mut text)?;
                files.push(change_notes::File {
                    name: names[at].clone(),
                    text,
                });
                Ok(())
            })?;
        Ok(files)
    }
}
