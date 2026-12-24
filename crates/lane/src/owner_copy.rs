use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, NoRoom};
use machines::Machine;
use serde::{Deserialize, Serialize};

use crate::command::{Ran, Run};
use crate::git::{AUTHOR, Git};
use crate::owner::{OwnerScope, fresh_server_id};
use crate::session_build::prepare_tree;
use crate::session_jobs::{JobNow, follow_job};
use crate::tools::{
    Budget, CheckRunner, RESTARTED, SESSION_ACTOR, Unanswered, resolve, tree_as_it_stands,
};
use crate::work::{NameGuard, hold, name_free};
use crate::workspace::{hold_trees, remove_work_tree};
use crate::{DEFAULT_GIT_LIMIT, Error};

pub const OWNER_COPIES_DIR: &str = "owner-copies";
const TREE: &str = "tree";
const KEPT: &str = "kept";
const MADE_FOR: &str = "made-for.json";
const ANSWER: &str = "answer";
const ANSWER_BEING_WRITTEN: &str = "answer.partial";
const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerCopy {
    state_dir: PathBuf,
    id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MadeFor {
    asked: String,
    files: String,
}

#[derive(Debug)]
struct HeldCopy {
    copy: OwnerCopy,
    made_for: MadeFor,
    _held: NameGuard,
}

#[derive(Debug, Default)]
pub struct OwnerCopies(BTreeMap<JobId, HeldCopy>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyAsk<'a> {
    pub asked: &'a str,
    pub run: &'a Run,
    pub wait: SignedDuration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyRun {
    Ended {
        files: String,
        ran: Ran,
        answer: Option<String>,
        output_tail: String,
    },
    Running {
        files: String,
        job: JobId,
        since: Timestamp,
        ran: SignedDuration,
        time_limit: SignedDuration,
        output: PathBuf,
    },
    WaitingForRoom {
        no_room: Box<NoRoom>,
    },
    NotPrepared {
        why: String,
    },
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Io {
        what,
        path: path.to_path_buf(),
        source,
    }
}

fn unless_missing(removed: std::io::Result<()>, path: &Path) -> Result<(), Error> {
    match removed {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(io("remove", path)(error)),
        _ => Ok(()),
    }
}

impl OwnerCopy {
    fn fresh(state_dir: &Path) -> Result<OwnerCopy, Error> {
        Ok(OwnerCopy {
            state_dir: resolve(state_dir.to_path_buf())?,
            id: fresh_server_id(),
        })
    }

    pub fn at(state_dir: &Path, dir: &Path) -> Option<OwnerCopy> {
        let dir = dir.canonicalize().ok()?;
        let copy = OwnerCopy {
            state_dir: state_dir.canonicalize().ok()?,
            id: dir.parent()?.file_name()?.to_str()?.to_owned(),
        };
        (copy.tree() == dir).then_some(copy)
    }

    fn is_worked_by(&self, job: &Job) -> bool {
        let tree = Path::new(OWNER_COPIES_DIR).join(&self.id).join(TREE);
        job.spec.dir.ends_with(tree)
    }

    fn dir(&self) -> PathBuf {
        self.state_dir.join(OWNER_COPIES_DIR).join(&self.id)
    }

    fn tree(&self) -> PathBuf {
        self.dir().join(TREE)
    }

    fn kept(&self) -> PathBuf {
        self.dir().join(KEPT)
    }

    pub fn keep_answer(&self, answer: &str) -> Result<(), Error> {
        let partial = self.dir().join(ANSWER_BEING_WRITTEN);
        let path = self.dir().join(ANSWER);
        std::fs::write(&partial, answer)
            .and_then(|()| std::fs::rename(&partial, &path))
            .map_err(io("write", &path))
    }

    fn answer(&self) -> Result<Option<String>, Error> {
        let path = self.dir().join(ANSWER);
        match std::fs::read_to_string(&path) {
            Ok(answer) => Ok(Some(answer)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io("read", &path)(error)),
        }
    }

    fn made_for(&self) -> Option<MadeFor> {
        let written = std::fs::read(self.dir().join(MADE_FOR)).ok()?;
        serde_json::from_slice(&written).ok()
    }

    pub fn remove_tree(&self) -> Result<(), Error> {
        let tree = self.tree();
        if tree.exists() {
            let repo = GIT.run(
                &tree,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )?;
            self.remove_tree_of(Path::new(&repo))?;
        }
        let kept = self.kept();
        unless_missing(std::fs::remove_dir_all(&kept), &kept)
    }

    fn remove_tree_of(&self, repo: &Path) -> Result<(), Error> {
        let trees = hold_trees(&self.state_dir)?;
        remove_work_tree(&trees, &GIT, repo, &self.tree())
    }

    fn remove(&self, checkout: &Path) -> Result<(), Error> {
        self.remove_tree_of(checkout)?;
        let dir = self.dir();
        unless_missing(std::fs::remove_dir_all(&dir), &dir)?;
        let lock = dir.with_extension("lock");
        unless_missing(std::fs::remove_file(&lock), &lock)
    }

    fn remove_or_warn(&self, checkout: &Path) {
        match self.remove(checkout) {
            Ok(()) => tracing::info!(name: "copy.removed", copy = self.id, "copy.removed"),
            Err(error) => {
                tracing::warn!(name: "copy.not_removed", copy = self.id, why = %error, "copy.not_removed");
            }
        }
    }

    fn all_in(state_dir: &Path) -> Result<Vec<OwnerCopy>, Error> {
        let state_dir = resolve(state_dir.to_path_buf())?;
        let dir = state_dir.join(OWNER_COPIES_DIR);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io("read", &dir)(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io("read", &dir))?;
            if entry.path().is_dir()
                && let Some(id) = entry.file_name().to_str()
            {
                found.push(OwnerCopy {
                    state_dir: state_dir.clone(),
                    id: id.to_owned(),
                });
            }
        }
        Ok(found)
    }
}

impl OwnerCopies {
    pub fn new() -> OwnerCopies {
        OwnerCopies::default()
    }

    fn made_for(&self, asked: &str) -> Option<JobId> {
        self.0
            .iter()
            .find(|(_, held)| held.made_for.asked == asked)
            .map(|(job, _)| *job)
    }
}

impl OwnerScope {
    pub fn files_as_they_stand(&self) -> Result<String, Error> {
        tree_as_it_stands(&self.checkout, &format!("{}-copy", self.server))
    }

    pub fn copy_under_way(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut OwnerCopies,
        asked: &str,
    ) -> Result<Option<JobId>, Error> {
        if let Some(job) = copies.made_for(asked) {
            return Ok(Some(job));
        }
        let left = OwnerCopy::all_in(runner.state_dir)?;
        for (_, job) in self.started(&runner.jobs())? {
            let Some(copy) = left.iter().find(|copy| copy.is_worked_by(&job)) else {
                continue;
            };
            let Some(made_for) = copy.made_for().filter(|made_for| made_for.asked == asked) else {
                continue;
            };
            let now = runner.clock.now();
            let job = runner.jobs().observe(job.id, now)?;
            if !OwnerScope::live(&job) {
                continue;
            }
            let held = HeldCopy {
                _held: hold(&copy.state_dir, OWNER_COPIES_DIR, &copy.id)?,
                copy: copy.clone(),
                made_for,
            };
            copies.0.insert(job.id, held);
            return Ok(Some(job.id));
        }
        Ok(None)
    }

    pub fn give_up_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut OwnerCopies,
        job: JobId,
        unanswered: &mut Unanswered,
    ) -> Result<(), Error> {
        let now = runner.clock.now();
        runner.jobs().stop(job, SESSION_ACTOR, RESTARTED, now)?;
        copies.0.remove(&job);
        unanswered.ran.remove(&job);
        Ok(())
    }

    pub fn follow_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut OwnerCopies,
        job: JobId,
        ask: &CopyAsk<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<CopyRun, Error> {
        let budget = Budget::start(runner.clock, ask.wait);
        self.follow_copy_within(runner, copies, job, (ask.run, budget), unanswered)
    }

    fn follow_copy_within(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut OwnerCopies,
        job: JobId,
        (run, budget): (&Run, Budget),
        unanswered: &mut Unanswered,
    ) -> Result<CopyRun, Error> {
        let now = follow_job(runner, run, job, budget, unanswered)?;
        let files = copies
            .0
            .get(&job)
            .map(|held| held.made_for.files.clone())
            .unwrap_or_default();
        let (ran, output_tail) = match now {
            JobNow::Ended { ran, output_tail } => (ran, output_tail),
            JobNow::Running {
                job,
                since,
                ran,
                time_limit,
                output,
                ..
            } => {
                return Ok(CopyRun::Running {
                    files,
                    job,
                    since,
                    ran,
                    time_limit,
                    output,
                });
            }
        };
        unanswered.ran.remove(&job);
        let answer = match copies.0.remove(&job) {
            Some(held) => {
                let answer = held.copy.answer();
                held.copy.remove_or_warn(&self.checkout);
                answer?
            }
            None => None,
        };
        Ok(CopyRun::Ended {
            files,
            ran,
            answer,
            output_tail,
        })
    }

    pub fn run_in_a_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut OwnerCopies,
        files: &str,
        ask: &CopyAsk<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<CopyRun, Error> {
        let span = tracing::info_span!("owner_copy", owner_session = self.server);
        let _entered = span.enter();
        let budget = Budget::start(runner.clock, ask.wait);
        let copy = OwnerCopy::fresh(runner.state_dir)?;
        let held = HeldCopy {
            _held: hold(&copy.state_dir, OWNER_COPIES_DIR, &copy.id)?,
            copy,
            made_for: MadeFor {
                asked: ask.asked.to_owned(),
                files: files.to_owned(),
            },
        };
        match self.start_in(runner, &held, ask.run, budget) {
            Ok(Ok(job)) => {
                copies.0.insert(job, held);
                self.follow_copy_within(runner, copies, job, (ask.run, budget), unanswered)
            }
            Ok(Err(no_room)) => {
                held.copy.remove_or_warn(&self.checkout);
                Ok(CopyRun::WaitingForRoom { no_room })
            }
            Err(error) => {
                held.copy.remove_or_warn(&self.checkout);
                match error {
                    Error::PrepareFailed { why, .. } => Ok(CopyRun::NotPrepared { why }),
                    other => Err(other),
                }
            }
        }
    }

    fn start_in(
        &self,
        runner: &mut CheckRunner<'_>,
        held: &HeldCopy,
        run: &Run,
        budget: Budget,
    ) -> Result<Result<JobId, Box<NoRoom>>, Error> {
        self.write_copy(held)?;
        let tree = held.copy.tree();
        prepare_tree(runner, &self.checkout, &tree, &held.copy.kept())?;
        let offered = self.offer_of_copies();
        let nth = self
            .started(&runner.jobs())?
            .iter()
            .filter(|(tag, _)| tag.server == self.server && tag.offered == offered)
            .map(|(tag, _)| tag.run)
            .max()
            .unwrap_or(0)
            + 1;
        let begun = self.begin_in(runner, &tree, (offered, nth), run, budget)?;
        Ok(begun.map(|job| job.id))
    }

    fn write_copy(&self, held: &HeldCopy) -> Result<(), Error> {
        let HeldCopy { copy, made_for, .. } = held;
        let dir = copy.dir();
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let path = dir.join(MADE_FOR);
        std::fs::write(&path, serde_json::to_vec(made_for)?).map_err(io("write", &path))?;
        let mut commit = AUTHOR.to_vec();
        commit.extend([
            "commit-tree",
            &made_for.files,
            "-p",
            "HEAD",
            "-m",
            "The checkout's files as they stood",
        ]);
        let commit = GIT.run(&self.checkout, &commit)?;
        let trees = hold_trees(&copy.state_dir)?;
        let tree = copy.tree().to_string_lossy().into_owned();
        GIT.run(
            &self.checkout,
            &["worktree", "add", "-q", "--detach", &tree, &commit],
        )?;
        drop(trees);
        tracing::info!(
            name: "copy.made",
            owner_session = self.server,
            copy = copy.id,
            files = made_for.files,
            "copy.made"
        );
        Ok(())
    }

    pub fn remove_copies_left(&self, runner: &mut CheckRunner<'_>) -> Result<(), Error> {
        for copy in OwnerCopy::all_in(runner.state_dir)? {
            if !name_free(&copy.state_dir, OWNER_COPIES_DIR, &copy.id)? {
                continue;
            }
            let mut in_use = false;
            for job in runner.jobs().list(None)? {
                if copy.is_worked_by(&job) && !job.state.is_final() {
                    let now = runner.clock.now();
                    let job = runner.jobs().observe(job.id, now)?;
                    in_use |= !job.state.is_final();
                }
            }
            if !in_use {
                copy.remove_or_warn(&self.checkout);
            }
        }
        Ok(())
    }
}
