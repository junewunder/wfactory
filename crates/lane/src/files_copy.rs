mod for_a_check;
mod trial;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::{SignedDuration, Timestamp};
use jobs::{Job, JobId, NoRoom};
use machines::Machine;
use serde::{Deserialize, Serialize};
use store::Store;
use tracker::UnitId;

use crate::asked_review::{ReviewReader, settle_reviews_left};
use crate::command::{Ran, Run};
use crate::early_failure::AnswersAt;
use crate::files_here::{files_here, git_tree_of};
use crate::git::{AUTHOR, Git};
use crate::owner::{OwnerScope, fresh_server_id};
use crate::session_build::prepare_tree;
use crate::session_jobs::{JobNow, follow_job};
use crate::tools::{
    Budget, CheckRunner, FAILED_BEFORE_TOOL, NEW_TESTS_TOOL, RunIn, SessionScope, Unanswered,
    resolve, unless_begun_meanwhile,
};
use crate::work::{NameGuard, SessionCopyTag, hold, name_free, name_lock};
use crate::workspace::{hold_trees, remove_work_tree};
use crate::{DEFAULT_GIT_LIMIT, Error};

pub use for_a_check::CHECK_COPIES_DIR;
pub use trial::{TRIALS_DIR, TrialTree};

pub const OWNER_COPIES_DIR: &str = "owner-copies";
pub const UNIT_COPIES_DIR: &str = "unit-copies";
const A_REVIEW: &str = "a review";
const TREE: &str = "tree";
const KEPT: &str = "kept";
const MADE_FOR: &str = "made-for.json";
const ANSWER: &str = "answer";
const ANSWER_BEING_WRITTEN: &str = "answer.partial";
const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesCopy {
    state_dir: PathBuf,
    under: &'static str,
    id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MadeFor {
    asked: String,
    files: String,
}

#[derive(Debug)]
pub(crate) struct HeldCopy {
    pub(crate) copy: FilesCopy,
    made_for: MadeFor,
    _held: NameGuard,
}

impl HeldCopy {
    pub(crate) fn of_a_review(copy: FilesCopy, files: &str) -> Result<HeldCopy, Error> {
        Ok(HeldCopy {
            _held: hold(&copy.state_dir, copy.under, &copy.id)?,
            copy,
            made_for: MadeFor {
                asked: String::from(A_REVIEW),
                files: files.to_owned(),
            },
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct FilesCopies(Arc<Mutex<Copies>>);

#[derive(Debug, Default)]
struct Copies {
    held: BTreeMap<JobId, HeldCopy>,
    read: BTreeMap<JobId, ReadCopy>,
}

#[derive(Debug)]
struct ReadCopy {
    files: String,
    answer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesToCopy {
    pub as_they_stand: String,
    pub tree: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum CopyOf<'a> {
    Files(&'a FilesToCopy),
    Commit(&'a str),
}

impl CopyOf<'_> {
    fn asked_with(self) -> &'static str {
        match self {
            CopyOf::Files(_) => NEW_TESTS_TOOL,
            CopyOf::Commit(_) => FAILED_BEFORE_TOOL,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyAsk<'a> {
    pub asked: &'a str,
    pub run: &'a Run,
    pub wait: SignedDuration,
}

type StillWanted<'a> = &'a dyn Fn(&Store) -> Result<(), Error>;

#[derive(Debug)]
pub(crate) enum CopyStart {
    Started(Box<Job>),
    Joined(JobId),
    WaitingForRoom { no_room: Box<NoRoom> },
    NotPrepared { why: String },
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

impl FilesCopy {
    pub fn at(state_dir: &Path, dir: &Path) -> Option<FilesCopy> {
        let dir = dir.canonicalize().ok()?;
        let state_dir = state_dir.canonicalize().ok()?;
        let id = dir.parent()?.file_name()?.to_str()?;
        [OWNER_COPIES_DIR, UNIT_COPIES_DIR]
            .map(|under| FilesCopy {
                state_dir: state_dir.clone(),
                under,
                id: id.to_owned(),
            })
            .into_iter()
            .find(|copy| copy.tree() == dir)
    }

    pub(crate) fn of_units(state_dir: &Path) -> Result<Vec<FilesCopy>, Error> {
        FilesCopy::all_in(state_dir, UNIT_COPIES_DIR)
    }

    pub(crate) fn session(&self) -> Option<(UnitId, u32, i64)> {
        SessionCopyTag::session_named_in(&self.id)
    }

    pub(crate) fn of_an_owner_is_worked_by(job: &Job) -> bool {
        let dir = &job.spec.dir;
        dir.ends_with(TREE)
            && dir
                .ancestors()
                .nth(2)
                .is_some_and(|under| under.ends_with(OWNER_COPIES_DIR))
    }

    pub(crate) fn is_worked_by(&self, job: &Job) -> bool {
        let tree = Path::new(self.under).join(&self.id).join(TREE);
        job.spec.dir.ends_with(tree)
    }

    pub(crate) fn dir(&self) -> PathBuf {
        self.state_dir.join(self.under).join(&self.id)
    }

    pub(crate) fn of_an_owners_session(state_dir: &Path, id: &str) -> Result<FilesCopy, Error> {
        Ok(FilesCopy {
            state_dir: resolve(state_dir.to_path_buf())?,
            under: OWNER_COPIES_DIR,
            id: id.to_owned(),
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn is_let_go(&self) -> Result<bool, Error> {
        name_free(&self.state_dir, self.under, &self.id)
    }

    pub(crate) fn tree(&self) -> PathBuf {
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

    pub(crate) fn remove(&self, checkout: &Path) -> Result<(), Error> {
        self.remove_tree_of(checkout)?;
        let dir = self.dir();
        unless_missing(std::fs::remove_dir_all(&dir), &dir)?;
        let lock = name_lock(&self.state_dir, self.under, &self.id);
        unless_missing(std::fs::remove_file(&lock), &lock)
    }

    fn remove_and_log(&self, checkout: &Path) -> Result<(), Error> {
        let removed = self.remove(checkout);
        match &removed {
            Ok(()) => tracing::info!(name: "copy.removed", copy = self.id, "copy.removed"),
            Err(error) => {
                tracing::warn!(name: "copy.not_removed", copy = self.id, why = %error, "copy.not_removed");
            }
        }
        removed
    }

    pub(crate) fn remove_or_warn(&self, checkout: &Path) {
        self.remove_and_log(checkout).ok();
    }

    fn all_in(state_dir: &Path, under: &'static str) -> Result<Vec<FilesCopy>, Error> {
        let state_dir = resolve(state_dir.to_path_buf())?;
        let dir = state_dir.join(under);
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
                found.push(FilesCopy {
                    state_dir: state_dir.clone(),
                    under,
                    id: id.to_owned(),
                });
            }
        }
        Ok(found)
    }
}

impl FilesCopies {
    pub fn new() -> FilesCopies {
        FilesCopies::default()
    }

    fn lock(&self) -> MutexGuard<'_, Copies> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_empty(&self) -> bool {
        self.lock().held.is_empty()
    }

    pub(crate) fn holds(&self, job: JobId) -> bool {
        self.lock().held.contains_key(&job)
    }

    pub(crate) fn hold(&self, job: JobId, copy: HeldCopy) {
        self.lock().held.insert(job, copy);
    }

    pub(crate) fn holds_no_more(&self, job: JobId) -> Option<HeldCopy> {
        self.lock().held.remove(&job)
    }

    fn read(&self, job: JobId, files: String, answer: Option<String>) {
        self.lock().read.insert(job, ReadCopy { files, answer });
    }

    fn answer_read(&self, job: JobId) -> Option<String> {
        self.lock().read.get(&job)?.answer.clone()
    }

    fn files_of(&self, job: JobId) -> Option<String> {
        let copies = self.lock();
        let held = copies.held.get(&job).map(|held| &held.made_for.files);
        held.or_else(|| Some(&copies.read.get(&job)?.files))
            .cloned()
    }

    fn made_for(&self, asked: &str) -> Option<JobId> {
        self.lock()
            .held
            .iter()
            .find(|(_, held)| held.made_for.asked == asked)
            .map(|(job, _)| *job)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopiedFor {
    Owner(Box<OwnerScope>),
    Unit(Box<SessionScope>),
}

impl CopiedFor {
    pub fn files_in(&self) -> &Path {
        match self {
            CopiedFor::Owner(owner) => &owner.checkout,
            CopiedFor::Unit(session) => &session.workspace,
        }
    }

    pub fn may_prove(&self) -> Vec<Run> {
        match self {
            CopiedFor::Owner(owner) => owner
                .may_run
                .iter()
                .filter(|check| !check.runs_for_each_package() && check.runs_whole())
                .map(|check| Run::from(&check.run))
                .collect(),
            CopiedFor::Unit(session) => session.ask.may_prove.clone(),
        }
    }

    fn server(&self) -> Option<&str> {
        match self {
            CopiedFor::Owner(owner) => Some(&owner.server),
            CopiedFor::Unit(_) => None,
        }
    }

    fn session(&self) -> Option<(UnitId, u32, i64)> {
        match self {
            CopiedFor::Owner(_) => None,
            CopiedFor::Unit(session) => Some((session.unit.id, session.attempt, session.effect)),
        }
    }

    fn span(&self) -> tracing::Span {
        match self {
            CopiedFor::Owner(owner) => {
                tracing::info_span!("owner_copy", owner_session = owner.server)
            }
            CopiedFor::Unit(session) => tracing::info_span!(
                "unit_copy",
                unit = session.unit.id.0,
                attempt = session.attempt,
                effect = session.effect
            ),
        }
    }

    fn under(&self) -> &'static str {
        match self {
            CopiedFor::Owner(_) => OWNER_COPIES_DIR,
            CopiedFor::Unit(_) => UNIT_COPIES_DIR,
        }
    }

    pub(crate) fn fresh_copy(&self, state_dir: &Path) -> Result<FilesCopy, Error> {
        let fresh = fresh_server_id();
        Ok(FilesCopy {
            state_dir: resolve(state_dir.to_path_buf())?,
            under: self.under(),
            id: match self.session() {
                None => fresh,
                Some(session) => format!("{}{fresh}", SessionCopyTag::of_session(session)),
            },
        })
    }

    fn started(&self, runner: &mut CheckRunner<'_>) -> Result<Vec<Job>, Error> {
        match (self, self.session()) {
            (CopiedFor::Owner(owner), _) => Ok(owner
                .started(runner.store.sql()?)?
                .into_iter()
                .map(|(_, job)| job)
                .collect()),
            (CopiedFor::Unit(_), None) => Ok(Vec::new()),
            (CopiedFor::Unit(_), Some(session)) => Ok(runner
                .jobs()
                .tagged_from(&SessionCopyTag::of_session(session))?),
        }
    }

    fn begin_in(
        &self,
        runner: &mut CheckRunner<'_>,
        tree: PathBuf,
        (called, run): (&str, &Run),
        (budget, still_wanted): (Budget, StillWanted<'_>),
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        unless_begun_meanwhile(|| {
            self.begin_numbered(runner, &tree, (called, run), (budget, still_wanted))
        })
    }

    fn begin_numbered(
        &self,
        runner: &mut CheckRunner<'_>,
        tree: &Path,
        (called, run): (&str, &Run),
        (budget, still_wanted): (Budget, StillWanted<'_>),
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        match self {
            CopiedFor::Owner(owner) => {
                let offered = owner.offer_of_copies();
                let last = owner
                    .started(runner.store.sql()?)?
                    .iter()
                    .filter(|(tag, _)| tag.server == owner.server && tag.offered == offered)
                    .map(|(tag, _)| tag.run)
                    .max();
                let nth = last.unwrap_or(0) + 1;
                owner.begin_in(
                    runner,
                    tree,
                    (offered, nth),
                    (called, run),
                    (budget, still_wanted),
                )
            }
            CopiedFor::Unit(session) => {
                let last = self
                    .started(runner)?
                    .iter()
                    .filter_map(|job| SessionCopyTag::parse(job.tag.as_deref()?))
                    .map(|tag| tag.run)
                    .max();
                let tag = SessionCopyTag {
                    unit: session.unit.id,
                    attempt: session.attempt,
                    effect: session.effect,
                    run: last.unwrap_or(0) + 1,
                };
                let copy = RunIn::Copy(tree.to_path_buf());
                let tag = tag.to_string();
                let began = session.start_run_if(runner, run, tag, (budget, still_wanted), copy)?;
                session.log_if_started(called, &began);
                Ok(began)
            }
        }
    }

    pub fn files_as_they_stand(&self) -> Result<FilesToCopy, Error> {
        let run = match self {
            CopiedFor::Owner(owner) => format!("{}-copy", owner.server),
            CopiedFor::Unit(session) => format!("e{}-copy", session.effect),
        };
        let here = files_here(self.files_in(), &run)?;
        Ok(FilesToCopy {
            as_they_stand: git_tree_of(&here.files).to_owned(),
            tree: here.tree_naming_commits,
        })
    }

    pub fn copy_under_way(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut FilesCopies,
        asked: &str,
    ) -> Result<Option<JobId>, Error> {
        if let Some(job) = copies.made_for(asked) {
            return Ok(Some(job));
        }
        let left = FilesCopy::all_in(runner.state_dir, self.under())?;
        for job in self.started(runner)? {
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
                _held: hold(&copy.state_dir, copy.under, &copy.id)?,
                copy: copy.clone(),
                made_for,
            };
            copies.hold(job.id, held);
            return Ok(Some(job.id));
        }
        Ok(None)
    }

    pub fn give_up_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut FilesCopies,
        job: JobId,
        unanswered: &mut Unanswered,
    ) -> Result<(), Error> {
        runner.stop_to_restart(job)?;
        copies.holds_no_more(job);
        unanswered.times_no_more(job);
        Ok(())
    }

    pub fn follow_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut FilesCopies,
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
        copies: &mut FilesCopies,
        job: JobId,
        (run, budget): (&Run, Budget),
        unanswered: &mut Unanswered,
    ) -> Result<CopyRun, Error> {
        let now = follow_job(runner, run, job, (budget, AnswersAt::TheEnd), unanswered)?;
        let files = copies.files_of(job).unwrap_or_default();
        let (ran, output_tail) = match now {
            JobNow::Ended {
                ran, output_tail, ..
            } => (ran, output_tail),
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
        Ok(CopyRun::Ended {
            files,
            ran,
            answer: self.done_with_copy(copies, job, unanswered)?,
            output_tail,
        })
    }

    pub(crate) fn done_with_copy(
        &self,
        copies: &mut FilesCopies,
        job: JobId,
        unanswered: &mut Unanswered,
    ) -> Result<Option<String>, Error> {
        unanswered.times_no_more(job);
        let Some(held) = copies.holds_no_more(job) else {
            return Ok(copies.answer_read(job));
        };
        let answer = held.copy.answer();
        held.copy.remove_or_warn(self.files_in());
        let answer = answer?;
        copies.read(job, held.made_for.files, answer.clone());
        Ok(answer)
    }

    pub fn run_in_a_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut FilesCopies,
        files: &FilesToCopy,
        ask: &CopyAsk<'_>,
        unanswered: &mut Unanswered,
    ) -> Result<CopyRun, Error> {
        let span = self.span();
        let _entered = span.enter();
        let budget = Budget::start(runner.clock, ask.wait);
        match self.start_copy(runner, copies, CopyOf::Files(files), ask, budget)? {
            CopyStart::Started(job) => {
                self.follow_copy_within(runner, copies, job.id, (ask.run, budget), unanswered)
            }
            CopyStart::Joined(job) => {
                self.follow_copy_within(runner, copies, job, (ask.run, budget), unanswered)
            }
            CopyStart::WaitingForRoom { no_room } => Ok(CopyRun::WaitingForRoom { no_room }),
            CopyStart::NotPrepared { why } => Ok(CopyRun::NotPrepared { why }),
        }
    }

    pub(crate) fn start_copy(
        &self,
        runner: &mut CheckRunner<'_>,
        copies: &mut FilesCopies,
        of: CopyOf<'_>,
        ask: &CopyAsk<'_>,
        budget: Budget,
    ) -> Result<CopyStart, Error> {
        let copy = self.fresh_copy(runner.state_dir)?;
        let held = HeldCopy {
            _held: hold(&copy.state_dir, copy.under, &copy.id)?,
            copy,
            made_for: MadeFor {
                asked: ask.asked.to_owned(),
                files: match of {
                    CopyOf::Files(files) => files.as_they_stand.clone(),
                    CopyOf::Commit(commit) => commit.to_owned(),
                },
            },
        };
        let not_made_meanwhile = |_: &Store| match copies.made_for(ask.asked) {
            Some(job) => Err(Error::JoinedARun { job: job.0 }),
            None => Ok(()),
        };
        match self.start_in(runner, (&held, of), ask.run, (budget, &not_made_meanwhile)) {
            Ok(Ok(job)) => {
                copies.hold(job.id, held);
                Ok(CopyStart::Started(Box::new(job)))
            }
            Ok(Err(no_room)) => {
                held.copy.remove_or_warn(self.files_in());
                Ok(CopyStart::WaitingForRoom { no_room })
            }
            Err(error) => {
                held.copy.remove_or_warn(self.files_in());
                match error {
                    Error::PrepareFailed { why, .. } => Ok(CopyStart::NotPrepared { why }),
                    Error::JoinedARun { job } => Ok(CopyStart::Joined(JobId(job))),
                    other => Err(other),
                }
            }
        }
    }

    fn start_in(
        &self,
        runner: &mut CheckRunner<'_>,
        (held, of): (&HeldCopy, CopyOf<'_>),
        run: &Run,
        within: (Budget, StillWanted<'_>),
    ) -> Result<Result<Job, Box<NoRoom>>, Error> {
        self.write_copy(held, of)?;
        let tree = held.copy.tree();
        prepare_tree(runner, self.files_in(), &tree, &held.copy.kept())?;
        self.begin_in(runner, tree, (of.asked_with(), run), within)
    }

    fn write_copy(&self, held: &HeldCopy, of: CopyOf<'_>) -> Result<(), Error> {
        self.write_copy_of(held, &self.commit_of(of)?)
    }

    pub(crate) fn commit_of(&self, of: CopyOf<'_>) -> Result<String, Error> {
        let files = match of {
            CopyOf::Files(files) => files,
            CopyOf::Commit(commit) => return Ok(commit.to_owned()),
        };
        let mut commit = AUTHOR.to_vec();
        commit.extend([
            "commit-tree",
            &files.tree,
            "-p",
            "HEAD",
            "-m",
            "The checkout's files as they stood",
        ]);
        Ok(GIT.run(self.files_in(), &commit)?)
    }

    pub(crate) fn write_copy_of(&self, held: &HeldCopy, commit: &str) -> Result<(), Error> {
        let HeldCopy { copy, made_for, .. } = held;
        let dir = copy.dir();
        std::fs::create_dir_all(&dir).map_err(io("create", &dir))?;
        let path = dir.join(MADE_FOR);
        std::fs::write(&path, serde_json::to_vec(made_for)?).map_err(io("write", &path))?;
        let trees = hold_trees(&copy.state_dir)?;
        let tree = copy.tree().to_string_lossy().into_owned();
        GIT.run(
            self.files_in(),
            &["worktree", "add", "-q", "--detach", &tree, commit],
        )?;
        drop(trees);
        let session = self.session();
        tracing::info!(
            name: "copy.made",
            owner_session = self.server(),
            unit = session.map(|(unit, _, _)| unit.0),
            attempt = session.map(|(_, attempt, _)| attempt),
            effect = session.map(|(_, _, effect)| effect),
            copy = copy.id,
            files = made_for.files,
            "copy.made"
        );
        Ok(())
    }
}

impl OwnerScope {
    pub fn remove_copies_after_session_end(
        &self,
        runner: &mut CheckRunner<'_>,
        reader: Option<&ReviewReader<'_>>,
    ) -> Result<(), Error> {
        let wait = crate::start::stop_wait_limit(runner.stop_timeout, runner.poll);
        self.remove_copies_within(runner, reader, wait)
    }

    pub fn remove_copies_left(
        &self,
        runner: &mut CheckRunner<'_>,
        reader: Option<&ReviewReader<'_>>,
    ) -> Result<(), Error> {
        self.remove_copies_within(runner, reader, SignedDuration::ZERO)
    }

    fn remove_copies_within(
        &self,
        runner: &mut CheckRunner<'_>,
        reader: Option<&ReviewReader<'_>>,
        wait_for_stops: SignedDuration,
    ) -> Result<(), Error> {
        let budget = Budget::start(runner.clock, wait_for_stops);
        let still_needed = settle_reviews_left(runner, reader, budget)?;
        for copy in FilesCopy::all_in(runner.state_dir, OWNER_COPIES_DIR)? {
            if still_needed.contains(copy.id()) || !copy.is_let_go()? {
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
