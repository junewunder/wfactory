use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use store::Store;
use tracker::Tracker;

use crate::mcp::ToolsOffered;
use crate::on_a_copy::DefaultWorker;
use crate::output::{Output, Render};
use crate::room_waits::RunnerParts;

const NOTHING_TO_RUN_WITH: &str =
    "nothing here can run a check: call this as a command of the factory";

pub struct Hand<'a, S = &'a mut Store> {
    pub(crate) store: S,
    pub(crate) state_dir: &'a Path,
    pub(crate) clock: &'a dyn Fn() -> Timestamp,
    pub(crate) root: Option<PathBuf>,
    pub(crate) gh: lane::Gh,
    pub(crate) scopes: Option<lane::Scopes>,
    pub(crate) owner_checks: Vec<lane::OperatorCheck>,
    pub(crate) checks_by_eye: Vec<lane::CheckByEye>,
    pub(crate) deciding_files: Option<lane::DecidingFiles>,
    pub(crate) issue_queues: Vec<lane::IssueQueue>,
    pub(crate) owner_jobs: Vec<lane::Run>,
    pub(crate) default_worker: Option<DefaultWorker>,
    pub(crate) stack_gates: Vec<crate::checks::GateOfStacks>,
    pub(crate) default_branch: DefaultBranch,
    pub(crate) starts: StartsBy,
    pub(crate) memory_reserve: u64,
    pub(crate) slot_limits: std::collections::BTreeMap<String, u32>,
    pub(crate) runs_checks_with: Option<RunnerParts>,
    pub(crate) offers: ToolsOffered,
    pub(crate) guards: Vec<crate::guard::Guard>,
    pub(crate) answer_by: Option<Instant>,
    pub(crate) out: Output,
}

#[derive(Debug, Clone, Default)]
pub struct DefaultBranch {
    pub remote: String,
    pub name: String,
    pub fork: Option<String>,
    pub commits: lane::Commits,
    pub resolvers: Vec<lane::Resolver>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct StartsBy {
    pub prepare: Option<lane::Prepare>,
    pub without_a_draft: bool,
}

impl DefaultBranch {
    pub fn tracking(&self) -> String {
        format!("refs/remotes/{}/{}", self.remote, self.name)
    }

    pub fn of(&self, checkout: &Path) -> lane::Repo {
        lane::Repo {
            root: checkout.to_path_buf(),
            remote: self.remote.clone(),
            branch: self.name.clone(),
            fork: self.fork.clone(),
            commits: self.commits.clone(),
        }
    }
}

impl<S> Hand<'_, S> {
    pub fn state_dir(&self) -> &Path {
        self.state_dir
    }

    pub fn now(&self) -> Timestamp {
        (self.clock)()
    }

    pub fn time_left_to_answer(&self) -> Option<Duration> {
        self.answer_by
            .map(|answer_by| answer_by.saturating_duration_since(os::call_began()))
    }

    pub fn root(&self) -> anyhow::Result<&Path> {
        self.root.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "this needs the factory's git checkout, and the directory it runs in is not in one"
            )
        })
    }

    pub fn default_branch(&self) -> anyhow::Result<lane::Repo> {
        Ok(self.default_branch.of(self.root()?))
    }

    pub fn starting(&self) -> anyhow::Result<lane::Starting> {
        Ok(lane::Starting {
            repo: self.default_branch()?,
            prepare: self.starts.prepare,
            issue_queues: self.issue_queues.clone(),
            opens_drafts: !self.starts.without_a_draft,
            holder: lane::SessionIds::of(|name| std::env::var(name).ok()).holder(),
        })
    }

    pub fn checkout<'c>(
        &'c self,
        session: Option<&'c str>,
        record: crate::CheckRecord<'c>,
        starting: &'c lane::Starting,
    ) -> anyhow::Result<crate::Checkout<'c>> {
        Ok(crate::Checkout {
            root: self.root()?,
            gh: &self.gh,
            state_dir: self.state_dir,
            default_branch: &self.default_branch,
            session,
            record,
            starting,
        })
    }

    pub fn gh(&self) -> &lane::Gh {
        &self.gh
    }

    pub fn scopes(&self) -> Option<&lane::Scopes> {
        self.scopes.as_ref()
    }

    #[deprecated(note = "use Hand::operator_checks")]
    pub fn owner_checks(&self) -> &[lane::OperatorCheck] {
        self.operator_checks()
    }

    pub fn operator_checks(&self) -> &[lane::OperatorCheck] {
        &self.owner_checks
    }

    pub fn unit_named(&self, name: &crate::UnitName) -> anyhow::Result<tracker::UnitId> {
        if let Some(id) = name.id() {
            return Ok(id);
        }
        let mut store = Store::open_to_read(&self.state_dir.join(crate::DATABASE_FILE))?;
        name.unit(
            &Tracker::new(&mut store),
            crate::unit_name::Repositories {
                issue_queues: &self.issue_queues,
                root: self.root.as_deref(),
            },
        )
    }

    pub fn memory_reserve(&self) -> u64 {
        self.memory_reserve
    }

    pub fn guards(&self) -> &[crate::guard::Guard] {
        &self.guards
    }

    #[deprecated(note = "use Hand::operator_jobs")]
    pub fn owner_jobs(&self) -> &[lane::Run] {
        self.operator_jobs()
    }

    pub fn operator_jobs(&self) -> &[lane::Run] {
        &self.owner_jobs
    }

    pub fn run_holds(&self, copy: &crate::RunCopy, rev: &str) -> crate::Holds {
        match self.root() {
            Ok(root) => copy.holds(root, rev),
            Err(error) => crate::Holds::CannotTell {
                why: error.to_string(),
            },
        }
    }

    pub fn say(&self, text: &str) -> anyhow::Result<()> {
        self.out.show(&Said {
            said: text.to_owned(),
        })
    }

    pub fn show_rows<T: Serialize>(
        &self,
        rows: &[T],
        line: fn(&T) -> String,
    ) -> anyhow::Result<()> {
        if self.out.json {
            self.out.show(&Shown {
                human: String::new(),
                json: serde_json::to_value(rows)?,
            })
        } else if rows.is_empty() {
            Ok(())
        } else {
            self.say(&rows.iter().map(line).collect::<Vec<_>>().join("\n"))
        }
    }

    pub fn show(&self, human: &str, json: &Value) -> anyhow::Result<()> {
        self.out.show(&Shown {
            human: human.to_owned(),
            json: json.clone(),
        })
    }
}

impl Hand<'_> {
    pub fn tracker(&mut self) -> Tracker<'_> {
        Tracker::new(self.store)
    }

    pub fn opened_session(
        &mut self,
        event: &crate::hook::Event,
    ) -> anyhow::Result<Option<tracker::OpenedSessionId>> {
        let now = self.now();
        crate::opened::Opened::by_a_hook(event)
            .map(|opened| opened.recorded_in(self.store, self.root.as_deref(), now))
            .transpose()
    }

    pub fn checks_at(&mut self, rev: &str) -> anyhow::Result<crate::ChecksAt> {
        let root = self.root()?.to_path_buf();
        crate::checks::checks_at(self.store, &root, rev, &self.stack_gates)
    }

    pub fn run_copy(&mut self) -> crate::RunCopy {
        crate::RunCopy::of_open_run(self.store, self.state_dir)
    }

    pub fn failed_at(
        &mut self,
        rev: &str,
        check: &lane::RunCheck,
    ) -> anyhow::Result<Option<lane::FailedAt>> {
        let root = self.root()?.to_path_buf();
        Ok(lane::failed_at(self.store.sql()?, &root, rev, check)?)
    }
}

impl Hand<'_, ()> {
    fn store_outside_a_unit(&self) -> anyhow::Result<Store> {
        anyhow::ensure!(
            std::env::var_os(lane::WF_UNIT).is_none(),
            crate::verified::OF_A_UNIT
        );
        let mut store = crate::commands::open_store(self.state_dir, self.now())?;
        if let Some(holder) = crate::jobs_heard::holder_running_this_command(&store)? {
            let held = tracker::Tracker::new(&mut store).held_by(&holder)?;
            anyhow::ensure!(held.is_empty(), crate::verified::OF_A_UNIT);
        }
        Ok(store)
    }

    fn scope(&self, checkout: &Path) -> lane::OwnerScope {
        lane::OwnerScope::new(checkout.to_path_buf(), Vec::new(), None)
            .with_checks(self.owner_checks.clone())
            .with_deciding_files(self.deciding_files.clone())
            .with_checks_by_eye(self.checks_by_eye.clone())
    }

    pub fn checks_a_tree(
        &self,
        asked: &crate::TreeToCheck<'_>,
    ) -> anyhow::Result<crate::TreeChecked> {
        let mut store = self.store_outside_a_unit()?;
        let scope = crate::checked_tree::scope_of(asked.tree, &self.scope(asked.tree))?;
        let repo = lane::Repo {
            branch: asked.base.to_owned(),
            ..self.default_branch.of(asked.tree)
        };
        let parts = self
            .runs_checks_with
            .as_ref()
            .context(NOTHING_TO_RUN_WITH)?;
        crate::factory::checked_to_the_end(asked, &scope, &mut store, parts, &repo)
    }

    pub fn verified(&self) -> anyhow::Result<crate::VerifiedHere> {
        let checkout = self.root()?.to_path_buf();
        let mut store = self.store_outside_a_unit()?;
        let scope = self.scope(&checkout);
        let verified = scope.verified(
            &mut store,
            &*jobs::job_runner()?,
            self.now(),
            &self.default_branch()?,
            &lane::OwnerChecks::new(),
            lane::VERIFIED_PARTS,
        )?;
        crate::VerifiedHere::of(verified, self.state_dir, &checkout)
    }

    pub(crate) fn with_store<T>(
        self,
        run: impl FnOnce(&mut Hand<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let store = crate::commands::open_store(self.state_dir, self.now())?;
        self.over(store, run)
    }

    pub(crate) fn with_a_store_whose_move_is_an_error<T>(
        self,
        run: impl FnOnce(&mut Hand<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let store = crate::commands::open_store_reporting_moves(self.state_dir, self.now())?;
        self.over(store, run)
    }

    fn over<T>(
        self,
        mut store: Store,
        run: impl FnOnce(&mut Hand<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        run(&mut Hand {
            store: &mut store,
            state_dir: self.state_dir,
            clock: self.clock,
            root: self.root,
            gh: self.gh,
            scopes: self.scopes,
            owner_checks: self.owner_checks,
            checks_by_eye: self.checks_by_eye,
            deciding_files: self.deciding_files,
            runs_checks_with: self.runs_checks_with,
            issue_queues: self.issue_queues,
            owner_jobs: self.owner_jobs,
            default_worker: self.default_worker,
            stack_gates: self.stack_gates,
            default_branch: self.default_branch,
            starts: self.starts,
            memory_reserve: self.memory_reserve,
            slot_limits: self.slot_limits.clone(),
            offers: self.offers,
            guards: self.guards,
            answer_by: self.answer_by,
            out: self.out,
        })
    }
}

#[derive(Serialize)]
struct Said {
    said: String,
}

impl Render for Said {
    fn human(&self) -> String {
        self.said.clone()
    }
}

struct Shown {
    human: String,
    json: Value,
}

impl Serialize for Shown {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.json.serialize(serializer)
    }
}

impl Render for Shown {
    fn human(&self) -> String {
        self.human.clone()
    }
}
