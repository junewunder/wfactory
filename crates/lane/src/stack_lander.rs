use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use jobs::{DiskSpace, JobId};
use machines::Machine;
use machines::stack_check::{Event, State};
use os::Disk;
use serde::{Deserialize, Serialize};

use crate::being_checked::{
    BEING_CHECKED_FOR, SAID_AGAIN_EVERY, say_no_stack_lander_runs, say_only,
    say_the_stack_lander_runs,
};
use crate::brings_back::{Lost, lost_in};
use crate::check_again::{DEFAULT_CHECKS_RUN_AGAIN, no_verdict_in};
use crate::company::{CompanyWait, LoneChange, WaitsForCompany, WaitsForSettling};
use crate::git::{AUTHOR, Git, ToolError};
use crate::hand_over::is_handed_over;
use crate::ignored_files::IgnoredFiles;
use crate::latest_checks::holding_a_landing;
use crate::pull_request::{
    LOG_TAIL_CHARS, Standing, Viewed, comment_of_link, is_ancestor,
    push_refused_for_a_moved_branch, said_of_open, shares_a_commit, tail, unmerged,
};
use crate::remarks_heard::{HeardOnBranches, unheard, written_by_wf};
use crate::resolver::{CleanMerge, Merge, NotWritten, Resolver, Settlement, mend_a_clean_merge};
use crate::stack_check::{StackCheck, stack_check};
use crate::stack_toolchain::{Looked, Toolchain};
use crate::workspace::{hold_trees, remove_work_tree};
use crate::{Error, Gh, Merges, Repo};

mod by_named_tests;
mod company;
mod conflicts;
mod gives_back;
mod kept_still;
mod moved;
mod solved_before;
mod to_try;

use by_named_tests::{FailedAlone, FailedTests, Split, TestsPassed};
use company::Readiness;
pub use conflicts::{
    ConflictSettler, Conflicts, FAILED_LOOKS_BORNE, MOST_TRIES_AT_A_CONFLICT,
    STACK_LANDER_CONFLICTS_TREE, Settling, ToSettle, Turn,
};
use conflicts::{SettledAgain, StackUnderCheck};
pub use gives_back::remove_stack_lander_builds;
use kept_still::KeptStill;
pub use kept_still::{KEPT_STILL_AT_MOST, KEPT_STILL_DIR};
use moved::{Lands, ListedNow};
pub use solved_before::SOLVED_CONFLICTS_DIR;
use to_try::{Group, ToTry};

pub const STACK_LANDER_STATUS: &str = "wf/stack-lander";
pub const QUICK_CHECK_PASSED_ON: &str = "WF_QUICK_CHECK_PASSED_ON";
pub const STACK_LANDER_DIR: &str = "stack-lander";
pub const DEFAULT_MOST_STACKED: usize = 16;
pub const DEFAULT_MOST_IGNORED_BYTES: u64 = 40 << 30;
const FAILURES_BELIEVED_ALONE: usize = 2;
const REMOTE_LACKS_IT: &str = "not our ref";
pub const STACK_LANDER_TREE: &str = "tree";
const LISTED_AT_MOST: usize = 200;
const SAID_AGAIN_AFTER_A_FAILURE: SignedDuration = SignedDuration::from_mins(1);
const LISTED_FIELDS: &str = "number,url,title,state,isDraft,isCrossRepository,headRefName,headRefOid,mergeable,statusCheckRollup,reviewDecision,reviews";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gated {
    Passed {
        job: JobId,
    },
    PassedBefore {
        job: JobId,
        by: StackGate,
    },
    Failed {
        why: String,
        output: String,
        failed_tests: Vec<String>,
    },
    NoVerdict {
        why: String,
    },
    DiskFull {
        why: String,
    },
    Stopped {
        why: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StackGate {
    Quick,
    NamedTests,
    Full,
}

impl StackGate {
    fn name(self) -> &'static str {
        match self {
            StackGate::Quick => "quick",
            StackGate::NamedTests => "named_tests",
            StackGate::Full => "full",
        }
    }
}

impl Gated {
    fn lands(&self) -> bool {
        self.passed_by(StackGate::Full) == Some(StackGate::Full)
    }

    fn passed_by(&self, asked: StackGate) -> Option<StackGate> {
        self.pass_of(asked).map(|pass| pass.by)
    }

    fn pass_of(&self, asked: StackGate) -> Option<Pass> {
        match *self {
            Gated::Passed { job } => Some(Pass { by: asked, job }),
            Gated::PassedBefore { job, by } => Some(Pass { by, job }),
            Gated::Failed { .. }
            | Gated::NoVerdict { .. }
            | Gated::DiskFull { .. }
            | Gated::Stopped { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Pass {
    by: StackGate,
    job: JobId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlierPasses {
    NotCounted,
    Counted,
    StartedSince(Timestamp),
}

pub struct ToGate<'a> {
    pub check: StackGate,
    pub tests: &'a [String],
    pub tree: &'a Path,
    pub commit: &'a str,
    pub files: &'a str,
    pub pull_requests: &'a [u64],
    pub still_to_land: &'a BTreeMap<u64, String>,
    pub earlier_passes: EarlierPasses,
    pub passed_quickly: bool,
    pub free_a_low_disk_before_the_start: &'a dyn Fn(),
    pub say_it_is_still_checked: &'a dyn Fn(),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StackLanded {
    pub pull_requests: Vec<u64>,
    pub commit: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StackRound {
    pub landed: Vec<StackLanded>,
    pub sent_back: Vec<u64>,
    pub conflicts: BTreeMap<u64, Vec<String>>,
    pub not_written_again: BTreeMap<u64, String>,
    pub fail_with_the_branch: Vec<u64>,
    pub without_a_verdict: BTreeMap<u64, String>,
    pub started_over: bool,
    pub no_verdict: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for_company: Option<WaitsForCompany>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits_for_settling: Option<WaitsForSettling>,
}

impl StackRound {
    pub fn did_nothing(&self) -> bool {
        *self == StackRound::default()
    }

    pub fn look_again_now(&self) -> bool {
        let moved_on = !self.landed.is_empty() || !self.sent_back.is_empty() || self.started_over;
        moved_on && self.no_verdict.is_none()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Finished {
    title: String,
    is_draft: bool,
    is_cross_repository: bool,
    head_ref_name: String,
    #[serde(flatten)]
    viewed: Viewed,
}

impl Finished {
    fn number(&self) -> u64 {
        self.viewed.number
    }

    fn head(&self) -> &str {
        &self.viewed.head_ref_oid
    }

    fn key(&self) -> (u64, String) {
        (self.number(), self.head().to_owned())
    }

    fn merge_message(&self) -> String {
        format!(
            "Merge pull request #{} from {}\n\n{}",
            self.number(),
            self.head_ref_name,
            self.title
        )
    }

    fn a_merge_tells_whether_it_conflicts(&mut self) {
        self.viewed.mergeable.clear();
    }

    fn is_handed_over(&self) -> bool {
        is_handed_over(&self.viewed)
    }

    fn passed_its_units_gate(&self, gate_status: &str) -> bool {
        self.head_ref_name.starts_with(tracker::BRANCH_PREFIX)
            && self.viewed.status_check_rollup.iter().any(|check| {
                check.context.as_deref() == Some(gate_status)
                    && check.standing() == Standing::Passed
            })
    }

    fn is_finished(&self, gate_status: &str) -> bool {
        !self.is_draft
            && !self.is_cross_repository
            && (self.passed_its_units_gate(gate_status) || self.is_handed_over())
            && holding_a_landing(&self.viewed.status_check_rollup).is_empty()
            && !self.viewed.awaits_a_review()
            && said_of_open(&self.viewed, self.head(), Merges::StackLander).is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    ToLand,
    FindsACulprit,
}

struct Stack {
    on: Vec<Finished>,
    purpose: Purpose,
    base: String,
    began: Timestamp,
    commit: String,
    files: String,
}

struct Sorted {
    pass_together: Vec<Finished>,
    left_out: Vec<Finished>,
    judged_alone: Vec<Finished>,
}

impl Sorted {
    fn new(
        pass_together: Vec<Finished>,
        left_out: Vec<Finished>,
        judged_alone: Vec<Finished>,
    ) -> Sorted {
        let mut placed = numbers(&pass_together);
        placed.extend(numbers(&left_out));
        let mut placed = BTreeSet::from_iter(placed);
        Sorted {
            pass_together,
            left_out,
            judged_alone: judged_alone
                .into_iter()
                .filter(|one| placed.insert(one.number()))
                .collect(),
        }
    }
}

struct Answer {
    by: StackGate,
    gated: Gated,
}

enum Merged {
    Onto,
    Conflicts(Vec<String>),
    NotWrittenAgain {
        why: String,
        gate_judges: bool,
        conflicted: Vec<String>,
    },
}

struct Refused {
    conflicted: Vec<String>,
    why_unsettled: Option<String>,
}

impl Refused {
    fn of(merged: &Merged) -> Option<Refused> {
        let (conflicted, why_unsettled) = match merged {
            Merged::Onto => return None,
            Merged::Conflicts(files) => (files, None),
            Merged::NotWrittenAgain {
                why, conflicted, ..
            } => (conflicted, Some(why.clone())),
        };
        (!conflicted.is_empty()).then(|| Refused {
            conflicted: conflicted.clone(),
            why_unsettled,
        })
    }
}

struct Failures {
    last: Gated,
    times: usize,
}

enum Alone {
    Fails { why: String, output: String },
    NotToBlame,
    BranchMoved,
    NotJudged { why: String },
}

enum Base {
    Passes,
    Fails,
    Moved,
    NoVerdict { why: String },
}

impl Base {
    fn of(gated: Gated) -> Base {
        match gated {
            Gated::Passed { .. } | Gated::PassedBefore { .. } => Base::Passes,
            Gated::Failed { .. } => Base::Fails,
            Gated::NoVerdict { why } | Gated::DiskFull { why } | Gated::Stopped { why } => {
                Base::NoVerdict { why }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SaysItRuns {
    looks_every: SignedDuration,
    again_at: Timestamp,
}

type ReadDisk = Box<dyn Fn(&Path) -> Result<Disk, String>>;
type ReadClock = Box<dyn Fn() -> Timestamp>;

pub struct StackLander {
    gh: Gh,
    repo: Repo,
    git: Git<'static>,
    state_dir: PathBuf,
    gate_status: String,
    most: usize,
    most_ignored_bytes: u64,
    read_disk: ReadDisk,
    read_clock: ReadClock,
    check: StackCheck,
    quick_check_first: bool,
    sorts_by_named_tests: bool,
    branch_passed_tests: Option<TestsPassed>,
    files_of_the_part_that_passed: Option<String>,
    checked_whole_again: BTreeSet<String>,
    branch_answered_this_round: Option<StackGate>,
    branch_failed_this_round: Option<(String, StackGate)>,
    say_again_at: Cell<Timestamp>,
    may_have_said_so: Cell<bool>,
    says_it_runs: Cell<Option<SaysItRuns>>,
    unmeasured_since_a_gate: bool,
    home: Option<PathBuf>,
    toolchain: Option<Toolchain>,
    same_toolchain_since: Option<Timestamp>,
    resolvers: Vec<Resolver>,
    passed: BTreeMap<String, Pass>,
    passed_this_round: BTreeMap<String, Pass>,
    files_that_passed_quickly: BTreeMap<String, JobId>,
    failed: BTreeMap<(StackGate, String), Failures>,
    sent_back: BTreeSet<(u64, String)>,
    still_to_land: Option<BTreeMap<u64, String>>,
    listed_now: ListedNow,
    left_out_and_not_judged: BTreeMap<(u64, String), Vec<String>>,
    failed_alone_in_the_sort: BTreeMap<(u64, String), FailedAlone>,
    set_apart: BTreeMap<(u64, String), String>,
    told_of_lost: BTreeSet<(u64, String)>,
    not_fetchable: BTreeSet<String>,
    tree_name: &'static str,
    conflicts: Option<Conflicts>,
    kept_still: KeptStill,
    lone_change_waits: Option<SignedDuration>,
    company_wait: CompanyWait,
    held_since: Option<Timestamp>,
    settling_waited_for: Option<(SettledAgain, WaitsForSettling)>,
    readiness: Readiness,
}

impl StackLander {
    pub fn new(gh: Gh, repo: Repo, state_dir: &Path, gate_status: &str) -> StackLander {
        let clock = gh.clock.clone();
        let kept_still = KeptStill::of_branch(state_dir, &repo.branch);
        StackLander {
            gh,
            repo,
            git: Git::limited_to(crate::DEFAULT_GIT_LIMIT),
            state_dir: state_dir.to_path_buf(),
            gate_status: gate_status.to_owned(),
            most: DEFAULT_MOST_STACKED,
            most_ignored_bytes: DEFAULT_MOST_IGNORED_BYTES,
            read_disk: Box::new(Disk::read),
            read_clock: Box::new(move || clock.now()),
            check: stack_check(state_dir),
            quick_check_first: false,
            sorts_by_named_tests: false,
            branch_passed_tests: None,
            files_of_the_part_that_passed: None,
            checked_whole_again: BTreeSet::new(),
            branch_answered_this_round: None,
            branch_failed_this_round: None,
            say_again_at: Cell::new(Timestamp::MIN),
            may_have_said_so: Cell::new(true),
            says_it_runs: Cell::new(None),
            unmeasured_since_a_gate: true,
            home: None,
            toolchain: None,
            same_toolchain_since: None,
            resolvers: Vec::new(),
            passed: BTreeMap::new(),
            passed_this_round: BTreeMap::new(),
            files_that_passed_quickly: BTreeMap::new(),
            failed: BTreeMap::new(),
            sent_back: BTreeSet::new(),
            still_to_land: None,
            listed_now: ListedNow::default(),
            left_out_and_not_judged: BTreeMap::new(),
            failed_alone_in_the_sort: BTreeMap::new(),
            set_apart: BTreeMap::new(),
            told_of_lost: BTreeSet::new(),
            not_fetchable: BTreeSet::new(),
            tree_name: STACK_LANDER_TREE,
            conflicts: None,
            kept_still,
            lone_change_waits: None,
            company_wait: CompanyWait::kept(state_dir),
            held_since: None,
            settling_waited_for: None,
            readiness: Readiness::default(),
        }
    }

    pub fn takes_settled_conflicts_from(mut self, conflicts: Conflicts) -> StackLander {
        conflicts.keeps_still(self.kept_still.clone());
        self.conflicts = Some(conflicts);
        self
    }

    pub fn most(mut self, most: usize) -> StackLander {
        self.most = most;
        self
    }

    pub fn quick_check_first(mut self, first: bool) -> StackLander {
        self.quick_check_first = first;
        self
    }

    pub fn checks_quickly_first(&self) -> bool {
        self.quick_check_first
    }

    pub fn knows_its_toolchain(&self) -> bool {
        self.toolchain.is_some()
    }

    pub fn most_ignored_bytes(mut self, bytes: u64) -> StackLander {
        self.most_ignored_bytes = bytes;
        self
    }

    pub fn reads_disk_with(
        mut self,
        read: impl Fn(&Path) -> Result<Disk, String> + 'static,
    ) -> StackLander {
        self.read_disk = Box::new(read);
        self
    }

    pub fn reads_clock_with(mut self, read: impl Fn() -> Timestamp + 'static) -> StackLander {
        self.read_clock = Box::new(read);
        self
    }

    pub fn home(mut self, home: Option<PathBuf>) -> StackLander {
        self.home = home;
        self
    }

    pub fn toolchain(mut self, command: &[String], env: BTreeMap<String, String>) -> StackLander {
        self.toolchain = Toolchain::named_by(command, env, &self.state_dir);
        self
    }

    pub fn resolve_with(mut self, resolvers: Vec<Resolver>) -> StackLander {
        self.resolvers = resolvers;
        self
    }

    pub fn resolvers(&self) -> &[Resolver] {
        &self.resolvers
    }

    pub fn still_to_land(&self) -> Option<&BTreeMap<u64, String>> {
        self.still_to_land.as_ref()
    }

    fn no_longer_waits(&mut self, pull_requests: &[u64]) {
        if let Some(waiting) = &mut self.still_to_land {
            waiting.retain(|number, _| !pull_requests.contains(number));
        }
    }

    pub fn waits_until(&self) -> Option<Timestamp> {
        self.check.cannot_run().map(|last| last.until)
    }

    pub fn say_it_runs(&self, looks_every: SignedDuration) {
        let now = (self.read_clock)();
        if self
            .says_it_runs
            .get()
            .is_some_and(|said| now < said.again_at)
        {
            return;
        }
        let after = |wait| now.saturating_add(wait).unwrap_or(Timestamp::MAX);
        self.says_it_runs.set(Some(SaysItRuns {
            looks_every,
            again_at: after(SAID_AGAIN_EVERY),
        }));
        let until = after(BEING_CHECKED_FOR.saturating_add(looks_every));
        let tip = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        let root = &self.repo.root;
        let said = self
            .git
            .run(root, &["fetch", "-q", &self.repo.remote])
            .and_then(|_| self.git.run(root, &["rev-parse", "--verify", &tip]))
            .and_then(|tip| say_the_stack_lander_runs(&self.repo, &tip, until));
        match said {
            Ok(()) => {
                tracing::info!(name: "stack_lander.said_it_runs", until = %until, "stack_lander.said_it_runs");
            }
            Err(why) => {
                tracing::warn!(name: "stack_lander.did_not_say_it_runs", why = %why, "stack_lander.did_not_say_it_runs");
            }
        }
    }

    pub fn ends(&mut self) {
        if self.says_it_runs.take().is_some()
            && let Err(why) = say_no_stack_lander_runs(&self.repo)
        {
            tracing::warn!(name: "stack_lander.still_says_it_runs", why = %why, "stack_lander.still_says_it_runs");
        }
        self.conflicts = None;
        self.say_nothing_is_checked();
        if self.check.state() != State::INITIAL {
            self.check_moved(Event::LanderEnded, "");
        }
        self.company_wait.lander_ended(&self.state_dir);
    }

    fn check_moved(&mut self, event: Event, why: &str) {
        if let Err(illegal) = self.check.moved(event, why, (self.read_clock)()) {
            tracing::warn!(name: "stack_check.illegal", why = %illegal, "stack_check.illegal");
            return;
        }
        if let Err(error) = self.check.keep(&self.state_dir) {
            tracing::warn!(name: "stack_check.not_kept", why = %error, "stack_check.not_kept");
        }
    }

    pub fn round<E: From<Error>>(
        &mut self,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<StackRound, E> {
        self.round_in_company(gate, &mut |_| Ok(true))
    }

    pub fn round_in_company<E: From<Error>>(
        &mut self,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
        company_may_come: &mut dyn FnMut(&LoneChange<'_>) -> Result<bool, E>,
    ) -> Result<StackRound, E> {
        let round = self.round_or_wait(gate, company_may_come)?;
        self.keeps_how_it_waits(&round);
        Ok(round)
    }

    fn round_or_wait<E: From<Error>>(
        &mut self,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
        company_may_come: &mut dyn FnMut(&LoneChange<'_>) -> Result<bool, E>,
    ) -> Result<StackRound, E> {
        let span = tracing::info_span!("stack_lander.round", branch = self.repo.branch);
        let _entered = span.enter();
        self.say_nothing_is_checked();
        if let Some(conflicts) = &self.conflicts {
            conflicts.nothing_is_checked();
        }
        self.keep_the_tree_within_its_bound();
        self.look_at_the_toolchain();
        self.passed_this_round.clear();
        self.branch_answered_this_round = None;
        self.branch_failed_this_round = None;
        let mut round = StackRound::default();
        if self.check.state() == State::CannotRun
            && let Base::NoVerdict { why } = self.branch_anew(StackGate::Full, gate)?
        {
            round.no_verdict = Some(why);
            return Ok(round);
        }
        let (not_judged, mut others): (Vec<Finished>, Vec<Finished>) = self
            .next_to_try()?
            .into_iter()
            .partition(|one| self.is_left_out_and_not_judged(one));
        let (left_out_by_tests, not_judged): (Vec<Finished>, Vec<Finished>) = not_judged
            .into_iter()
            .partition(|one| !self.tests_that_left_out(one).is_empty());
        let Some(mut wait) = self.judged_by_what_left_them_out(not_judged, &mut round, gate)?
        else {
            return Ok(round);
        };
        wait.extend(left_out_by_tests);
        self.puts_the_settled_first(&mut others);
        let mut may_wait = wait.is_empty();
        let mut to_try = ToTry::new(others, wait);
        while let Some(Group { asked, purpose }) = to_try.next() {
            let (not_judged, mut asked): (Vec<Finished>, Vec<Finished>) = asked
                .into_iter()
                .partition(|one| self.is_left_out_and_not_judged(one));
            let Some(pass_alone) =
                self.judged_by_what_left_them_out(not_judged, &mut round, gate)?
            else {
                return Ok(round);
            };
            asked.extend(pass_alone);
            let mut judged_alone: Vec<Finished> = Vec::new();
            let settled_again = self.settled_again_now();
            let stacked = self.stacked(&asked, purpose, &mut round, &mut judged_alone)?;
            may_wait &= judged_alone.is_empty();
            to_try.try_each_alone_at_the_end(judged_alone);
            let Some(mut stack) = stacked else {
                match self.branch_under_what_is_held_back(&asked, gate)? {
                    Base::Passes => {}
                    Base::Fails => to_try.try_next(asked, purpose),
                    Base::Moved => {
                        round.started_over = true;
                        break;
                    }
                    Base::NoVerdict { why } => {
                        round.no_verdict = Some(why);
                        break;
                    }
                }
                continue;
            };
            round.waits_for_settling =
                settled_again.and_then(|settling| self.waits_for_settling(settling, &stack));
            if round.waits_for_settling.is_some() {
                return Ok(round);
            }
            if std::mem::take(&mut may_wait) {
                round.waits_for_company =
                    self.waits_for_company(&stack, &asked, &round, company_may_come)?;
                if round.waits_for_company.is_some() {
                    return Ok(round);
                }
            }
            let Some(answer) = self.answered(&stack, gate)? else {
                to_try.try_next(stack.on, purpose);
                continue;
            };
            if answer.gated.lands() {
                if self.landed(&stack, &mut round, &mut to_try)? {
                    continue;
                }
                break;
            }
            if let Gated::Stopped { why } = answer.gated {
                round.no_verdict = Some(why);
                return Ok(round);
            }
            if self.any_left_before_the_next_check(&stack) {
                to_try.try_next(stack.on, purpose);
                continue;
            }
            if stack.on.len() > 1 {
                if let Gated::NoVerdict { why } = &answer.gated
                    && let Some(why) = self.keeps_it_whole(answer.by, why, gate)?
                {
                    round.no_verdict = Some(why);
                    return Ok(round);
                }
                match self.how_to_split(&stack, &answer, gate)? {
                    Split::Sort(failed) => {
                        let tests = failed.as_ref();
                        let Some(mut sorted) = self.sorted(stack.on, tests, &mut round, gate)?
                        else {
                            return Ok(round);
                        };
                        let full_check_first = failed.is_some() && !sorted.pass_together.is_empty();
                        let tests = failed.map(|failed| failed.names).unwrap_or_default();
                        let left_out = sorted.left_out.iter();
                        self.left_out_and_not_judged
                            .extend(left_out.map(|one| (one.key(), tests.clone())));
                        if !full_check_first {
                            let left_out = std::mem::take(&mut sorted.left_out);
                            let Some(pass_alone) =
                                self.judged_by_what_left_them_out(left_out, &mut round, gate)?
                            else {
                                return Ok(round);
                            };
                            sorted.left_out = pass_alone;
                        }
                        to_try.try_sorted(sorted);
                        continue;
                    }
                    Split::CheckWholeAgain => {
                        to_try.try_next(stack.on, purpose);
                        continue;
                    }
                    Split::Halve => {}
                    Split::StartOver => {
                        self.name_what_was_merged_past(&stack.base, stack.began);
                        round.started_over = true;
                        break;
                    }
                    Split::NoVerdict { why } => {
                        round.no_verdict = Some(why);
                        break;
                    }
                }
                let second = stack.on.split_off(stack.on.len() / 2);
                to_try.try_next(second, Purpose::FindsACulprit);
                to_try.try_next(stack.on, Purpose::FindsACulprit);
                continue;
            }
            let Answer { by, mut gated } = answer;
            let no_verdict = matches!(gated, Gated::NoVerdict { .. });
            let base = if no_verdict
                && !self.branch_failed_at(&stack.base, by)
                && pass_by(&self.passed_this_round, &stack.base, by).is_none()
            {
                self.branch_anew(by, gate)?
            } else {
                self.passes_alone(&stack.base, by, gate)?
            };
            if no_verdict && matches!(base, Base::Passes) {
                self.branch_answered(by);
            }
            if matches!((&base, &gated), (Base::Passes, Gated::Failed { .. })) {
                self.git
                    .restore(&self.tree(), &stack.commit)
                    .map_err(Error::from)?;
                let again = match self.confirmed_by_its_tests(&stack, by, &gated, gate)? {
                    Some(gated) => Some(Answer { by, gated }),
                    None => self.answered(&stack, gate)?,
                };
                let Some(again) = again else {
                    to_try.try_next(stack.on, purpose);
                    continue;
                };
                if again.gated.lands() {
                    if self.landed(&stack, &mut round, &mut to_try)? {
                        continue;
                    }
                    break;
                }
                if let Gated::Stopped { why } = again.gated {
                    round.no_verdict = Some(why);
                    return Ok(round);
                }
                if again.by != by {
                    to_try.try_next(stack.on, purpose);
                    continue;
                }
                gated = again.gated;
            }
            for one in &stack.on {
                match (&base, &gated) {
                    (Base::Passes, Gated::Failed { why, output, .. }) => {
                        self.send_back(one, &stack.base, why, output)?;
                        round.sent_back.push(one.number());
                    }
                    (Base::Fails, Gated::Failed { .. }) => {
                        tracing::warn!(name: "stack_lander.fails_with_the_branch", pull_request = one.number(), base = stack.base, "stack_lander.fails_with_the_branch");
                        round.fail_with_the_branch.push(one.number());
                    }
                    (Base::Passes | Base::Fails, Gated::NoVerdict { why }) => {
                        tracing::warn!(name: "stack_lander.set_apart", pull_request = one.number(), head = one.head(), base = stack.base, why, "stack_lander.set_apart");
                        self.set_apart.insert(one.key(), stack.base.clone());
                        self.frees_what_is_set_apart(one.number());
                        if let Some(conflicts) = &self.conflicts {
                            conflicts.sets_apart(one.head());
                        }
                        round.without_a_verdict.insert(one.number(), why.clone());
                    }
                    _ => {}
                }
            }
            match base {
                Base::Passes => to_try.try_the_groups_as_one(),
                Base::Fails => {}
                Base::Moved => {
                    self.name_what_was_merged_past(&stack.base, stack.began);
                    round.started_over = true;
                    break;
                }
                Base::NoVerdict { why } => {
                    round.no_verdict = Some(why);
                    break;
                }
            }
        }
        Ok(round)
    }

    fn say_what_is_checked(&self, on: &[Finished]) {
        let now = (self.read_clock)();
        let after = |wait| now.saturating_add(wait).unwrap_or(Timestamp::MAX);
        let (until, again_at) = (after(BEING_CHECKED_FOR), after(SAID_AGAIN_EVERY));
        self.say_again_at.set(again_at);
        let conflicts = self.conflicts.as_ref().map(Conflicts::to_say);
        let mut says = conflicts
            .as_ref()
            .map(conflicts::ToSay::says)
            .unwrap_or_default();
        for head in on.iter().map(Finished::head) {
            if !says.in_hand.contains(&head) {
                says.in_hand.push(head);
            }
        }
        if !says.nothing() {
            self.may_have_said_so.set(true);
        }
        match say_only(&self.repo, &says, until) {
            Ok(()) => {
                self.may_have_said_so.set(!says.nothing());
                tracing::info!(name: "stack_lander.said_what_is_checked", pull_requests = ?numbers(on), until = %until, "stack_lander.said_what_is_checked");
            }
            Err(why) => {
                self.say_again_at.set(after(SAID_AGAIN_AFTER_A_FAILURE));
                tracing::warn!(name: "stack_lander.did_not_say_what_is_checked", pull_requests = ?numbers(on), why = %why, "stack_lander.did_not_say_what_is_checked");
            }
        }
    }

    fn say_nothing_is_checked(&self) {
        let conflicts = self.conflicts.as_ref();
        let now = (self.read_clock)();
        let news = conflicts.is_some_and(|conflicts| conflicts.has_news(now));
        let all_said = conflicts.is_some_and(|conflicts| !conflicts.a_stack_is_checked())
            && now < self.say_again_at.get();
        if news || (self.may_have_said_so.get() && !all_said) {
            self.say_what_is_checked(&[]);
        }
    }

    fn say_again_when_due(&self, on: &[Finished]) {
        if let Some(said) = self.says_it_runs.get() {
            self.say_it_runs(said.looks_every);
        }
        let now = (self.read_clock)();
        let conflicts = self.conflicts.as_ref();
        let news = conflicts.is_some_and(|conflicts| conflicts.has_news(now));
        let due = !on.is_empty() && now >= self.say_again_at.get();
        if news || due {
            self.say_what_is_checked(on);
        }
    }

    fn landed(
        &mut self,
        stack: &Stack,
        round: &mut StackRound,
        to_try: &mut ToTry,
    ) -> Result<bool, Error> {
        let landed = self.landed_as_checked(stack, round, to_try);
        self.say_nothing_is_checked();
        landed
    }

    fn landed_as_checked(
        &mut self,
        stack: &Stack,
        round: &mut StackRound,
        to_try: &mut ToTry,
    ) -> Result<bool, Error> {
        let landed = match self.lands(stack)? {
            Lands::As(commit) => self.pushed(&stack.base, &commit)?.then_some(commit),
            Lands::NotOnAMovedBranch => None,
            Lands::Without { at, why } => {
                let withdrawn = stack.on[at].number();
                let below = stack.on[..at].to_vec();
                tracing::info!(name: "stack_lander.started_over", pull_request = withdrawn, why, next = ?numbers(&below), commit = stack.commit, base = stack.base, "stack_lander.started_over");
                round.started_over = true;
                let any_below = !below.is_empty();
                if any_below {
                    to_try.try_next(below, Purpose::ToLand);
                }
                return Ok(any_below);
            }
        };
        let Some(commit) = landed else {
            let why = format!("{} moved", self.repo.branch);
            tracing::info!(name: "stack_lander.started_over", why, commit = stack.commit, base = stack.base, "stack_lander.started_over");
            self.name_what_was_merged_past(&stack.base, stack.began);
            round.started_over = true;
            return Ok(false);
        };
        let landed = StackLanded {
            pull_requests: numbers(&stack.on),
            commit,
        };
        tracing::info!(name: "stack_lander.landed", pull_requests = ?landed.pull_requests, commit = landed.commit, checked = stack.commit, "stack_lander.landed");
        self.no_longer_waits(&landed.pull_requests);
        self.frees_what_landed(&landed.pull_requests);
        round.landed.push(landed);
        if let Some(conflicts) = &self.conflicts {
            conflicts.landed(&stack.on);
        }
        Ok(true)
    }

    fn name_what_was_merged_past(&self, base: &str, began: Timestamp) {
        let checked_ms = (self.read_clock)().duration_since(began).as_millis();
        match self.merged_past(base) {
            Ok(Some(merged)) => {
                tracing::warn!(name: "stack_lander.merged_by_hand", merged, base, checked_ms, "stack_lander.merged_by_hand");
            }
            Ok(None) => {}
            Err(why) => {
                tracing::warn!(name: "stack_lander.move_not_read", base, checked_ms, why = %why, "stack_lander.move_not_read");
            }
        }
    }

    fn merged_past(&self, base: &str) -> Result<Option<String>, Error> {
        let root = &self.repo.root;
        self.git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let tip = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        if !is_ancestor(&self.git, root, base, &tip)? {
            return Ok(None);
        }
        let since = format!("{base}..{tip}");
        let merged = self.git.run(
            root,
            &[
                "log",
                "--first-parent",
                "--reverse",
                "--format=%h %s",
                &since,
            ],
        )?;
        Ok(Some(merged).filter(|merged| !merged.is_empty()))
    }

    fn sorted<E: From<Error>>(
        &mut self,
        failed_together: Vec<Finished>,
        tests: Option<&FailedTests>,
        round: &mut StackRound,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Option<Sorted>, E> {
        self.failed_alone_in_the_sort.clear();
        let mut pass_together: Vec<Finished> = Vec::new();
        let mut left_out = Vec::new();
        let mut judged_alone = Vec::new();
        let mut to_add = Vec::from(halves_last_first(failed_together));
        while let Some(adding) = to_add.pop() {
            let asked: Vec<Finished> = pass_together.iter().chain(&adding).cloned().collect();
            let purpose = Purpose::FindsACulprit;
            let Some(stack) = self.stacked(&asked, purpose, round, &mut judged_alone)? else {
                continue;
            };
            let before = numbers(&pass_together);
            let mut added = stack.on.clone();
            added.retain(|one| !before.contains(&one.number()));
            if added.is_empty() {
                continue;
            }
            if !tests.is_some_and(|tests| tests.failed_on(&stack)) {
                let names = tests.map_or(&[][..], |tests| &tests.names);
                let Answer { by, gated } = self.sorting_gated(&stack, names, gate)?;
                match gated {
                    Gated::Passed { .. } | Gated::PassedBefore { .. } => {
                        self.files_of_the_part_that_passed = tests.map(|_| stack.files);
                        pass_together = stack.on;
                        continue;
                    }
                    Gated::Stopped { why } => {
                        round.no_verdict = Some(why);
                        return Ok(None);
                    }
                    Gated::NoVerdict { why } if by == StackGate::Quick && stack.on.len() > 1 => {
                        if let Some(why) = self.keeps_it_whole(by, &why, gate)? {
                            round.no_verdict = Some(why);
                            return Ok(None);
                        }
                    }
                    Gated::Failed { .. } => {
                        if let [one] = stack.on.as_slice() {
                            let failed = FailedAlone::new(&stack, names, by);
                            self.failed_alone_in_the_sort.insert(one.key(), failed);
                        }
                    }
                    Gated::DiskFull { .. } => {
                        to_add.push(added);
                        continue;
                    }
                    Gated::NoVerdict { .. } => {}
                }
            }
            if added.len() > 1 {
                to_add.extend(halves_last_first(added));
            } else {
                left_out.append(&mut added);
            }
        }
        let sorted = Sorted::new(pass_together, left_out, judged_alone);
        if let Some(tests) = tests {
            tracing::info!(name: "stack_lander.sorted_by_named_tests", tests = ?tests.names, pass_together = ?numbers(&sorted.pass_together), left_out = ?numbers(&sorted.left_out), judged_alone = ?numbers(&sorted.judged_alone), "stack_lander.sorted_by_named_tests");
        } else {
            tracing::info!(name: "stack_lander.sorted_by_the_quick_check", pass_together = ?numbers(&sorted.pass_together), left_out = ?numbers(&sorted.left_out), judged_alone = ?numbers(&sorted.judged_alone), "stack_lander.sorted_by_the_quick_check");
        }
        Ok(Some(sorted))
    }

    fn judged_by_what_left_them_out<E: From<Error>>(
        &mut self,
        left_out: Vec<Finished>,
        round: &mut StackRound,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Option<Vec<Finished>>, E> {
        let mut not_sent_back = Vec::new();
        for one in left_out {
            let alone = std::slice::from_ref(&one);
            let purpose = Purpose::FindsACulprit;
            if let Some(stack) = self.stacked(alone, purpose, round, &mut Vec::new())? {
                let tests = self.tests_that_left_out(&one);
                match self.fails_alone(&stack, &tests, gate)? {
                    Alone::Fails { why, output } => {
                        self.send_back(&one, &stack.base, &why, &output)?;
                        round.sent_back.push(one.number());
                    }
                    Alone::NotToBlame => not_sent_back.push(one.clone()),
                    Alone::BranchMoved => {
                        self.name_what_was_merged_past(&stack.base, stack.began);
                        round.started_over = true;
                        return Ok(None);
                    }
                    Alone::NotJudged { why } => {
                        round.no_verdict = Some(why);
                        return Ok(None);
                    }
                }
            } else {
                not_sent_back.push(one.clone());
            }
            self.left_out_and_not_judged.remove(&one.key());
            self.failed_alone_in_the_sort.remove(&one.key());
        }
        Ok(Some(not_sent_back))
    }

    fn fails_alone<E: From<Error>>(
        &mut self,
        stack: &Stack,
        tests: &[String],
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Alone, E> {
        self.look_at_the_toolchain();
        let failed_by = if let Some(by) = self.failed_alone_by(stack, tests) {
            by
        } else {
            let first = self.sorting_gated(stack, tests, gate)?;
            match first.gated {
                Gated::Failed { .. } => first.by,
                Gated::Stopped { why } => return Ok(Alone::NotJudged { why }),
                _ => return Ok(Alone::NotToBlame),
            }
        };
        match self.branch_passes_what_sorts(&stack.base, failed_by, tests, gate)? {
            Base::Passes => {}
            Base::Fails => return Ok(Alone::NotToBlame),
            Base::Moved => return Ok(Alone::BranchMoved),
            Base::NoVerdict { why } => return Ok(Alone::NotJudged { why }),
        }
        self.git
            .restore(&self.tree(), &stack.commit)
            .map_err(Error::from)?;
        if self.any_left_before_the_next_check(stack) {
            return Ok(Alone::NotToBlame);
        }
        let again = self.sorting_gated(stack, tests, gate)?;
        Ok(match again.gated {
            Gated::Failed { why, output, .. } if again.by == failed_by => {
                Alone::Fails { why, output }
            }
            Gated::Stopped { why } => Alone::NotJudged { why },
            _ => Alone::NotToBlame,
        })
    }

    fn keeps_it_whole<E: From<Error>>(
        &mut self,
        by: StackGate,
        why: &str,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Option<String>, E> {
        if self.branch_answered_this_round >= Some(by) {
            return Ok(None);
        }
        if self.check.state() == State::INITIAL {
            self.check_moved(Event::NoVerdictOnAStack, why);
            return Ok(Some(why.to_owned()));
        }
        Ok(match self.branch_anew(by, gate)? {
            Base::NoVerdict { why } => Some(why),
            Base::Passes | Base::Fails | Base::Moved => None,
        })
    }

    fn branch_answered(&mut self, by: StackGate) {
        self.branch_answered_this_round = self.branch_answered_this_round.max(Some(by));
    }

    fn branch_failed_at(&self, base: &str, check: StackGate) -> bool {
        matches!(&self.branch_failed_this_round, Some((tip, by)) if tip == base && *by <= check)
    }

    fn checks_up_to(&self, last: StackGate) -> Vec<StackGate> {
        [StackGate::Quick, StackGate::Full]
            .into_iter()
            .filter(|check| *check != StackGate::Quick || self.quick_check_first)
            .filter(|check| *check <= last)
            .collect()
    }

    fn passes_alone<E: From<Error>>(
        &mut self,
        base: &str,
        last: StackGate,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        self.look_at_the_toolchain();
        if self.branch_failed_at(base, last) {
            return Ok(Base::Fails);
        }
        let asks_the_store = self.same_toolchain_since.is_some();
        if !asks_the_store && let Some(pass) = pass_by(&self.passed, base, last) {
            tracing::info!(name: "stack_lander.branch_passed_before", commit = base, check = last.name(), relied_on_job = pass.job.0, relied_on_check = pass.by.name(), "stack_lander.branch_passed_before");
            return Ok(Base::Passes);
        }
        let alone = self.branch_alone()?;
        if alone.base != base {
            return Ok(Base::Moved);
        }
        let mut checks = self.checks_up_to(last);
        checks.retain(|check| asks_the_store || pass_by(&self.passed, base, *check).is_none());
        let earlier_passes = self
            .same_toolchain_since
            .map_or(EarlierPasses::NotCounted, EarlierPasses::StartedSince);
        self.branch_gated(&alone, &checks, earlier_passes, gate)
    }

    fn look_at_the_toolchain(&mut self) {
        let tree = self.tree();
        let dir = if tree.is_dir() {
            &tree
        } else {
            &self.repo.root
        };
        let Some(toolchain) = &mut self.toolchain else {
            return;
        };
        self.same_toolchain_since = match toolchain.look(dir, &self.state_dir, &self.read_clock) {
            Looked::Same { since } => Some(since),
            Looked::Changed { since } => {
                self.passed.clear();
                self.passed_this_round.clear();
                self.files_that_passed_quickly.clear();
                self.failed.clear();
                self.failed_alone_in_the_sort.clear();
                self.branch_passed_tests = None;
                self.checked_whole_again.clear();
                self.branch_failed_this_round = None;
                self.forgets_that_the_branch_fails();
                Some(since)
            }
            Looked::Unknown => None,
        };
    }

    fn earlier_passes_of(&self, stack: &Stack) -> EarlierPasses {
        if stack.on.len() != 1 {
            return EarlierPasses::NotCounted;
        }
        match (&self.toolchain, self.same_toolchain_since) {
            (None, _) => EarlierPasses::Counted,
            (Some(_), Some(since)) => EarlierPasses::StartedSince(since),
            (Some(_), None) => EarlierPasses::NotCounted,
        }
    }

    fn branch_anew<E: From<Error>>(
        &mut self,
        last: StackGate,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        let alone = self.branch_alone()?;
        self.look_at_the_toolchain();
        let checks = self.checks_up_to(last);
        self.branch_gated(&alone, &checks, EarlierPasses::NotCounted, gate)
    }

    fn branch_gated<E: From<Error>>(
        &mut self,
        alone: &Stack,
        checks: &[StackGate],
        earlier_passes: EarlierPasses,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Base, E> {
        let mut base = Base::Passes;
        for (at, check) in checks.iter().enumerate() {
            if at > 0 {
                self.git
                    .restore(&self.tree(), &alone.commit)
                    .map_err(Error::from)?;
            }
            let gated = self.gated_anew(alone, *check, &[], earlier_passes, gate)?;
            let ran_now = matches!(gated, Gated::Passed { .. });
            base = Base::of(gated);
            if !matches!(base, Base::Passes) {
                break;
            }
            if ran_now && at + 1 == checks.len() {
                self.branch_gave_a_verdict(*check);
            }
        }
        Ok(base)
    }

    fn branch_gave_a_verdict(&mut self, by: StackGate) {
        self.branch_answered(by);
        if by == StackGate::Full && self.check.state() != State::INITIAL {
            self.check_moved(Event::Answered, "");
        }
    }

    fn unheard_on(&self, one: &Finished, heard: &HeardOnBranches) -> Result<usize, Error> {
        match heard.if_it_listens(&one.head_ref_name) {
            Some(heard) => Ok(unheard(&self.gh, &self.repo.root, one.number(), &heard)?.len()),
            None => Ok(0),
        }
    }

    fn without_unheard_remarks(
        &self,
        finished: Vec<Finished>,
    ) -> Result<(Vec<Finished>, Vec<Finished>), Error> {
        let (mut heard_all, mut others) = (Vec::new(), Vec::new());
        if finished.is_empty() {
            return Ok((heard_all, others));
        }
        let heard = HeardOnBranches::read(&self.git, &self.repo)?;
        for one in finished {
            match self.unheard_on(&one, &heard)? {
                0 => heard_all.push(one),
                remarks => {
                    tracing::info!(name: "stack_lander.remarks_unheard", pull_request = one.number(), head = one.head(), remarks, "stack_lander.remarks_unheard");
                    others.push(one);
                }
            }
        }
        Ok((heard_all, others))
    }

    fn next_to_try(&mut self) -> Result<Vec<Finished>, Error> {
        let (finished, not_finished) = self.finished_and_not()?;
        let open = finished.iter().chain(&not_finished);
        self.frees_what_closed(&open.map(Finished::number).collect());
        self.counts_conflicts_github_names(&not_finished)?;
        self.still_to_land = Some(finished.iter().map(Finished::key).collect());
        let (apart, others): (Vec<_>, Vec<_>) = finished
            .into_iter()
            .partition(|one| self.set_apart.contains_key(&one.key()));
        if !others.is_empty() || apart.is_empty() {
            return Ok(others);
        }
        let (_, tip) = self.at_the_branch()?;
        Ok(apart
            .into_iter()
            .filter(|one| self.set_apart.get(&one.key()) != Some(&tip))
            .collect())
    }

    fn finished_and_not(&mut self) -> Result<(Vec<Finished>, Vec<Finished>), Error> {
        let mut open = self.listed()?;
        if self.conflicts.is_some() {
            for one in &mut open {
                one.a_merge_tells_whether_it_conflicts();
            }
        }
        let (finished, mut not_finished): (Vec<_>, Vec<_>) =
            open.into_iter().partition(|one| self.may_land(one));
        let (mut finished, unheard) = self.without_unheard_remarks(finished)?;
        self.puts_the_settled_first(&mut finished);
        not_finished.extend(unheard);
        let now = (self.read_clock)();
        self.readiness
            .saw(&finished, &not_finished, &self.gate_status, now);
        Ok((finished, not_finished))
    }

    fn may_land(&self, one: &Finished) -> bool {
        one.is_finished(&self.gate_status) && !self.sent_back.contains(&one.key())
    }

    fn open(&self) -> Result<Vec<Finished>, Error> {
        let at_most = LISTED_AT_MOST.to_string();
        let args = [
            "pr",
            "list",
            "--state",
            "open",
            "--base",
            &self.repo.branch,
            "--limit",
            &at_most,
            "--json",
            LISTED_FIELDS,
        ];
        let shown = self.gh.run(&self.repo.root, &args)?;
        let mut open: Vec<Finished> =
            serde_json::from_str(&shown).map_err(|error| Error::GhAnswer {
                asked: args.join(" "),
                answer: self.gh.answer_in_an_error(&shown),
                why: error.to_string(),
            })?;
        let reviews = open.iter().flat_map(|one| {
            let reviews = one.viewed.reviews.iter();
            reviews.map(|review| (one.number(), review.id.as_str()))
        });
        let trusted = self.gh.trusted_among(&self.repo.root, "pr", reviews)?;
        for one in &mut open {
            if one.is_handed_over() {
                one.a_merge_tells_whether_it_conflicts();
            }
            one.viewed
                .reviews
                .retain(|review| trusted.comment(&review.id));
        }
        open.sort_by_key(Finished::number);
        Ok(open)
    }

    fn tree(&self) -> PathBuf {
        self.state_dir.join(STACK_LANDER_DIR).join(self.tree_name)
    }

    fn fetched_tip(&self) -> Result<String, ToolError> {
        let root = &self.repo.root;
        self.git.run(root, &["fetch", "-q", &self.repo.remote])?;
        let tip = format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch);
        self.git.run(root, &["rev-parse", "--verify", &tip])
    }

    fn at_the_branch(&self) -> Result<(PathBuf, String), Error> {
        let root = &self.repo.root;
        let base = self.fetched_tip()?;
        let tree = self.tree();
        if !is_a_work_tree(&self.git, &tree)? {
            let trees = hold_trees(&self.state_dir)?;
            remove_work_tree(&trees, &self.git, root, &tree)?;
            self.git.run(root, &["worktree", "prune"])?;
            let shown = tree.to_string_lossy();
            self.git
                .run(root, &["worktree", "add", "-q", "--detach", &shown, &base])?;
        } else {
            self.remove_the_lock_a_killed_git_left(&tree)?;
        }
        self.git.restore(&tree, &base)?;
        Ok((tree, base))
    }

    fn keep_the_tree_within_its_bound(&mut self) {
        let unmeasured = std::mem::take(&mut self.unmeasured_since_a_gate);
        self.remove_ignored_files_if(unmeasured);
    }

    fn remove_ignored_files_if(&self, may_be_past_the_bound: bool) {
        if let Err(why) = self.remove_ignored_files(may_be_past_the_bound) {
            tracing::warn!(name: "stack_lander.ignored_files_not_removed", tree = self.tree_name, why = %why, "stack_lander.ignored_files_not_removed");
        }
    }

    fn remove_ignored_files(&self, may_be_past_the_bound: bool) -> Result<(), Error> {
        let low_on_disk =
            (self.read_disk)(&self.state_dir).is_ok_and(|disk| DiskSpace::from(disk).needs_owner());
        let tree = self.tree();
        if !(low_on_disk || may_be_past_the_bound) || !is_a_work_tree(&self.git, &tree)? {
            return Ok(());
        }
        let ignored = IgnoredFiles::of(&self.git, &tree)?;
        if ignored.is_empty() || !(low_on_disk || ignored.bytes() > self.most_ignored_bytes) {
            return Ok(());
        }
        let removed = ignored.remove();
        tracing::info!(name: "stack_lander.removed_ignored_files", tree = self.tree_name, bytes_freed = removed.bytes_freed, low_on_disk, most_ignored_bytes = self.most_ignored_bytes, "stack_lander.removed_ignored_files");
        if let Some(why) = removed.failed {
            tracing::warn!(name: "stack_lander.ignored_files_not_removed", tree = self.tree_name, why, "stack_lander.ignored_files_not_removed");
        }
        Ok(())
    }

    fn remove_the_lock_a_killed_git_left(&self, tree: &Path) -> Result<(), Error> {
        let lock = self
            .git
            .run(tree, &["rev-parse", "--git-path", "index.lock"])?;
        let lock = tree.join(lock);
        match std::fs::remove_file(&lock) {
            Ok(()) => {
                tracing::warn!(name: "stack_lander.removed_lock", lock = %lock.display(), "stack_lander.removed_lock");
                Ok(())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(Error::Io {
                what: "remove",
                path: lock,
                source,
            }),
        }
    }

    fn branch_alone(&self) -> Result<Stack, Error> {
        let (tree, base) = self.at_the_branch()?;
        Ok(Stack {
            on: Vec::new(),
            purpose: Purpose::ToLand,
            began: (self.read_clock)(),
            commit: base.clone(),
            files: self.git.run(&tree, &["rev-parse", "HEAD^{tree}"])?,
            base,
        })
    }

    fn moved_back_from(&mut self, tree: &Path) -> Result<Vec<String>, Error> {
        let asked = format!(
            "repos/{{owner}}/{{repo}}/activity?ref=refs/heads/{}&activity_type=force_push&per_page=100",
            self.repo.branch
        );
        let shown = self.gh.run(
            &self.repo.root,
            &["api", &asked, "--paginate", "--jq", ".[].before"],
        )?;
        let tips: Vec<String> = shown.lines().map(str::to_owned).collect();
        for tip in &tips {
            let commit = format!("{tip}^{{commit}}");
            if self.not_fetchable.contains(tip)
                || self.git.ran(tree, &["cat-file", "-e", &commit])?.code == Some(0)
            {
                continue;
            }
            let fetch = ["fetch", "-q", &self.repo.remote, tip];
            let fetched = self.git.ran(tree, &fetch)?;
            if fetched.code != Some(0) {
                if !fetched.stderr.contains(REMOTE_LACKS_IT) {
                    return Err(crate::git::failed(tree, &fetch, &fetched).into());
                }
                tracing::warn!(name: "stack_lander.dropped_tip_not_fetched", tip, why = fetched.stderr.trim(), "stack_lander.dropped_tip_not_fetched");
                self.not_fetchable.insert(tip.clone());
            }
        }
        Ok(tips)
    }

    fn tell_of_lost(&mut self, one: &Finished, lost: &Lost) -> Result<bool, Error> {
        tracing::warn!(name: "stack_lander.would_bring_back", pull_request = one.number(), head = one.head(), commits = lost.ids_named(), "stack_lander.would_bring_back");
        if self.told_of_lost.contains(&one.key()) {
            return Ok(false);
        }
        let fence = fence_around(&lost.named);
        let onto = &self.repo.branch;
        let remote = &self.repo.remote;
        let head = one.head();
        let to_keep_its_own_work = if one.is_handed_over() {
            format!(
                "No unit works on it: to land only its own work, rebase the branch's own commits onto {onto}, push them and hand it over again."
            )
        } else {
            String::from(
                "The unit that opened it stops too, and its reason gives the commands that keep only its own work.",
            )
        };
        let body = format!(
            "{onto} was moved back, and {head} still holds commits it dropped, so landing this pull request would bring them back. It did not land. The commits:\n\n{fence}text\n{}\n{fence}\n\n{to_keep_its_own_work} To land the dropped commits with this pull request after all, run this in a checkout:\n\n```sh\ngit push {remote} {} &&\ngh api 'repos/{{owner}}/{{repo}}/statuses/{head}' --silent -f state=success -f context={STACK_LANDER_STATUS}\n```",
            lost.named, lost.let_through
        );
        let says = format!("Holds commits {onto} dropped when it was moved back");
        self.comment_and_fail(one, &body, &says)?;
        self.told_of_lost.insert(one.key());
        self.no_longer_waits(&[one.number()]);
        Ok(true)
    }

    fn stacked(
        &mut self,
        asked: &[Finished],
        purpose: Purpose,
        round: &mut StackRound,
        judged_alone: &mut Vec<Finished>,
    ) -> Result<Option<Stack>, Error> {
        if asked.is_empty() {
            return Ok(None);
        }
        self.look_who_left_since_a_check();
        let (tree, base) = self.at_the_branch()?;
        let moved_back_from = self.moved_back_from(&tree)?;
        self.frees_what_took_too_long();
        let judged_alone_before = judged_alone.len();
        let mut any_conflicts = false;
        let mut on: Vec<Finished> = Vec::new();
        for one in asked {
            if on.len() == self.most {
                break;
            }
            if self.sent_back.contains(&one.key()) || self.passes_over_if_it_left(one) {
                continue;
            }
            let commit = format!("{}^{{commit}}", one.head());
            let known = self
                .git
                .ran(&tree, &["rev-parse", "--verify", "--quiet", &commit])?;
            if known.code != Some(0) || is_ancestor(&self.git, &tree, one.head(), "HEAD")? {
                tracing::info!(name: "stack_lander.passed_over", pull_request = one.number(), head = one.head(), fetched = known.code == Some(0), "stack_lander.passed_over");
                continue;
            }
            let lost = lost_in(
                &self.git,
                &tree,
                &self.repo,
                &one.head_ref_name,
                &[one.head()],
                moved_back_from.clone(),
            )?;
            if let Some(lost) = lost {
                if self.tell_of_lost(one, &lost)? {
                    round.sent_back.push(one.number());
                }
                continue;
            }
            if !shares_a_commit(&self.git, &tree, one.head(), "HEAD")? {
                tracing::warn!(name: "stack_lander.shares_no_commit", pull_request = one.number(), head = one.head(), "stack_lander.shares_no_commit");
                continue;
            }
            if self.is_held_back(&tree, &base, one) {
                continue;
            }
            round.conflicts.remove(&one.number());
            round.not_written_again.remove(&one.number());
            let merged = self.merged_onto(&tree, one, asked.len() == 1)?;
            if matches!(merged, Merged::Conflicts(_))
                && self.merged_as_settled(&tree, one, purpose)?
            {
                on.push(one.clone());
                continue;
            }
            if one.is_handed_over()
                && !self.settles_it_meanwhile(one)
                && let Some(refused) = self.conflicts_with_the_branch(&tree, &base, one, &merged)?
            {
                self.send_back_unmerged(one, &base, &refused)?;
                self.conflicts_at_this_head(one, &refused.conflicted);
                any_conflicts = true;
                round.sent_back.push(one.number());
                continue;
            }
            match merged {
                Merged::Onto => on.push(one.clone()),
                Merged::NotWrittenAgain {
                    why, gate_judges, ..
                } => {
                    if gate_judges && on.is_empty() {
                        judged_alone.push(one.clone());
                    }
                    let why = self.without_paths(&why);
                    tracing::warn!(name: "stack_lander.not_written_again", pull_request = one.number(), head = one.head(), why, after = ?numbers(&on), "stack_lander.not_written_again");
                    round.not_written_again.insert(one.number(), why);
                }
                Merged::Conflicts(files) => {
                    tracing::info!(name: "stack_lander.left_out", pull_request = one.number(), head = one.head(), conflicts = ?files, after = ?numbers(&on), "stack_lander.left_out");
                    self.conflicts_at_this_head(one, &files);
                    any_conflicts = true;
                    round.conflicts.insert(one.number(), files);
                }
            }
        }
        if any_conflicts {
            for one in &on {
                if self.is_held_back(&tree, &base, one) {
                    judged_alone.truncate(judged_alone_before);
                    return self.stacked(asked, purpose, round, judged_alone);
                }
            }
        }
        if on.is_empty() {
            return Ok(None);
        }
        Ok(Some(Stack {
            on,
            purpose,
            base,
            began: (self.read_clock)(),
            commit: self.git.head(&tree)?,
            files: self.git.run(&tree, &["rev-parse", "HEAD^{tree}"])?,
        }))
    }

    fn merged_onto(&self, tree: &Path, one: &Finished, alone: bool) -> Result<Merged, Error> {
        let before = self.git.head(tree)?;
        let message = one.merge_message();
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["merge", "-q", "--no-ff", "-m", &message, one.head()]);
        let ran = self.git.ran(tree, &args)?;
        if ran.code == Some(0) {
            let merge = CleanMerge {
                before: &before,
                merged_in: one.head(),
                base: Some(&before),
            };
            let not_written = mend_a_clean_merge(&self.git, tree, &merge, &self.resolvers)?;
            let Some(not_written) = not_written else {
                return Ok(Merged::Onto);
            };
            let gate_judges = matches!(not_written, NotWritten::CommandFailed(_));
            let why = not_written.why();
            if gate_judges && alone {
                tracing::warn!(name: "stack_lander.gates_it_not_written_again", pull_request = one.number(), head = one.head(), why = self.without_paths(&why), "stack_lander.gates_it_not_written_again");
                return Ok(Merged::Onto);
            }
            self.git.restore(tree, &before)?;
            return Ok(Merged::NotWrittenAgain {
                why,
                gate_judges,
                conflicted: Vec::new(),
            });
        }
        let conflicted = unmerged(&self.git, tree)?;
        if conflicted.is_empty() {
            return Err(crate::git::failed(tree, &args, &ran).into());
        }
        let settled = self.settled(tree, one, &before, &conflicted);
        self.git.restore(tree, &before)?;
        let files = match settled {
            Ok(Ok(files)) => files,
            Ok(Err(None)) => return Ok(Merged::Conflicts(conflicted)),
            Ok(Err(Some(why))) => {
                return Ok(Merged::NotWrittenAgain {
                    why,
                    gate_judges: false,
                    conflicted,
                });
            }
            Err(why) => {
                tracing::warn!(name: "stack_lander.resolvers_failed", pull_request = one.number(), head = one.head(), why = %why, "stack_lander.resolvers_failed");
                return Ok(Merged::Conflicts(conflicted));
            }
        };
        self.commit_merge(tree, one, &before, &files)?;
        Ok(Merged::Onto)
    }

    fn commit_merge(
        &self,
        tree: &Path,
        one: &Finished,
        before: &str,
        files: &str,
    ) -> Result<String, ToolError> {
        let commit = self.merge_commit(tree, files, [before, one.head()], &one.merge_message())?;
        self.git.restore(tree, &commit)?;
        Ok(commit)
    }

    fn merge_commit(
        &self,
        tree: &Path,
        files: &str,
        [onto, merged_in]: [&str; 2],
        message: &str,
    ) -> Result<String, ToolError> {
        let mut args: Vec<&str> = AUTHOR.to_vec();
        args.extend(["commit-tree", files, "-p", onto, "-p", merged_in]);
        args.extend(["-m", message]);
        self.git.run(tree, &args)
    }

    fn conflicts_with_the_branch(
        &self,
        tree: &Path,
        base: &str,
        one: &Finished,
        merged: &Merged,
    ) -> Result<Option<Refused>, Error> {
        let Some(refused) = Refused::of(merged) else {
            return Ok(None);
        };
        let stacked = self.git.head(tree)?;
        if stacked == base {
            return Ok(Some(refused));
        }
        self.git.restore(tree, base)?;
        let alone = self.merged_onto(tree, one, false)?;
        self.git.restore(tree, &stacked)?;
        Ok(Refused::of(&alone))
    }

    fn settled(
        &self,
        tree: &Path,
        one: &Finished,
        stacked: &str,
        conflicted: &[String],
    ) -> Result<Result<String, Option<String>>, ToolError> {
        let settles = |file: &String| self.resolvers.iter().any(|by| by.settles(file));
        if !conflicted.iter().all(settles) {
            return Ok(Err(None));
        }
        let merged_as_a_lane_does = Merge {
            git: self.git,
            path: tree,
            head: one.head(),
            base: stacked,
            waits_to_be_committed: false,
        };
        let Settlement {
            conflicted: left,
            not_written,
        } = merged_as_a_lane_does.settle_with(&self.resolvers, |ran| {
            tracing::info!(name: "stack_lander.resolver_ran", pull_request = one.number(), head = one.head(), onto = stacked, resolver = ran.resolver, handed = ran.handed, settled = ran.settled, left = ran.left, "stack_lander.resolver_ran");
        })?;
        if not_written.is_some() || !left.is_empty() {
            return Ok(Err(not_written));
        }
        self.git.run(tree, &["write-tree"]).map(Ok)
    }

    fn answered<E: From<Error>>(
        &mut self,
        stack: &Stack,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Option<Answer>, E> {
        if self.any_left_before_the_next_check(stack) {
            return Ok(None);
        }
        let passed_the_sort = self.files_of_the_part_that_passed.take();
        if self.quick_check_first && passed_the_sort.as_ref() != Some(&stack.files) {
            let by = StackGate::Quick;
            let gated = self.gated(stack, by, gate)?;
            if gated.passed_by(by) != Some(by) {
                return Ok(Some(Answer { by, gated }));
            }
            self.git
                .restore(&self.tree(), &stack.commit)
                .map_err(Error::from)?;
            if self.any_left_before_the_next_check(stack) {
                return Ok(None);
            }
        }
        let by = StackGate::Full;
        let gated = self.gated(stack, by, gate)?;
        Ok(Some(Answer { by, gated }))
    }

    fn gated<E: From<Error>>(
        &mut self,
        stack: &Stack,
        check: StackGate,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Gated, E> {
        self.look_at_the_toolchain();
        let believed_after = if stack.on.len() == 1 {
            FAILURES_BELIEVED_ALONE
        } else {
            1
        };
        if check == StackGate::Quick
            && let Some(job) = self.files_that_passed_quickly.get(&stack.files)
        {
            return Ok(Gated::Passed { job: *job });
        }
        let key = (check, stack.files.clone());
        if let Some(known) = self.failed.get(&key)
            && known.times >= believed_after
        {
            tracing::info!(name: "stack_lander.failed_before", pull_requests = ?numbers(&stack.on), commit = stack.commit, files = stack.files, check = check.name(), "stack_lander.failed_before");
            return Ok(known.last.clone());
        }
        let earlier_passes = self.earlier_passes_of(stack);
        let gated = self.gated_anew(stack, check, &[], earlier_passes, gate)?;
        if matches!(gated, Gated::Failed { .. }) {
            let times = self.failed.get(&key).map_or(0, |known| known.times) + 1;
            let last = gated.clone();
            self.failed.insert(key, Failures { last, times });
        }
        Ok(gated)
    }

    fn gated_anew<E: From<Error>>(
        &mut self,
        stack: &Stack,
        check: StackGate,
        tests: &[String],
        earlier_passes: EarlierPasses,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Gated, E> {
        let mut tries = 1;
        loop {
            let why = match self.gated_once(stack, check, tests, earlier_passes, gate)? {
                Gated::DiskFull { why } => why,
                answered => return Ok(answered),
            };
            if !stack.on.is_empty() && self.any_left_before_the_next_check(stack) {
                return Ok(Gated::DiskFull { why });
            }
            if tries > DEFAULT_CHECKS_RUN_AGAIN {
                let why = no_verdict_in(tries, &why);
                if stack.on.is_empty() && check != StackGate::NamedTests {
                    self.check_moved(Event::NoVerdictOnTheBranch, &why);
                }
                return Ok(Gated::NoVerdict { why });
            }
            tracing::warn!(name: "stack_lander.runs_again", pull_requests = ?numbers(&stack.on), commit = stack.commit, check = check.name(), tries, why, "stack_lander.runs_again");
            self.git
                .restore(&self.tree(), &stack.commit)
                .map_err(Error::from)?;
            tries += 1;
        }
    }

    fn gated_once<E: From<Error>>(
        &mut self,
        stack: &Stack,
        check: StackGate,
        tests: &[String],
        earlier_passes: EarlierPasses,
        gate: &mut dyn FnMut(&ToGate<'_>) -> Result<Gated, E>,
    ) -> Result<Gated, E> {
        let pull_requests = numbers(&stack.on);
        let span = tracing::info_span!("stack_lander.gate", pull_requests = ?pull_requests, commit = stack.commit, base = stack.base, check = check.name());
        let _entered = span.enter();
        tracing::info!(name: "stack_lander.gating", pull_requests = ?pull_requests, commit = stack.commit, check = check.name(), tests = ?tests, "stack_lander.gating");
        self.waits_no_longer();
        let tree = self.tree();
        self.unmeasured_since_a_gate = true;
        self.listed_now.a_check_starts();
        if !stack.on.is_empty() {
            if let Some(conflicts) = &self.conflicts {
                let purpose = match check {
                    StackGate::NamedTests => Purpose::FindsACulprit,
                    StackGate::Quick | StackGate::Full => stack.purpose,
                };
                conflicts.is_checked(StackUnderCheck {
                    commit: stack.commit.clone(),
                    base: stack.base.clone(),
                    on: stack.on.iter().map(Finished::key).collect(),
                    purpose,
                });
            }
            self.say_what_is_checked(&stack.on);
        }
        let gated = gate(&ToGate {
            check,
            tests,
            tree: &tree,
            commit: &stack.commit,
            files: &stack.files,
            pull_requests: &pull_requests,
            still_to_land: self.still_to_land.as_ref().unwrap_or(&BTreeMap::new()),
            earlier_passes,
            passed_quickly: self.files_that_passed_quickly.contains_key(&stack.files),
            free_a_low_disk_before_the_start: &|| self.remove_ignored_files_if(false),
            say_it_is_still_checked: &|| self.say_again_when_due(&stack.on),
        });
        if !matches!(&gated, Ok(gated) if gated.lands()) {
            self.say_nothing_is_checked();
        }
        let gated = gated?;
        let (relied_on_job, relied_on_check) = match &gated {
            Gated::PassedBefore { job, by } => (Some(job.0), Some(by.name())),
            _ => (None, None),
        };
        let (verdict, why) = match &gated {
            Gated::Passed { .. } => ("passed", ""),
            Gated::PassedBefore { .. } => ("passed_before", ""),
            Gated::Failed { why, .. } => ("failed", why.as_str()),
            Gated::NoVerdict { why } | Gated::DiskFull { why } => ("no_verdict", why.as_str()),
            Gated::Stopped { why } => ("stopped", why.as_str()),
        };
        tracing::info!(name: "stack_lander.gated", pull_requests = ?pull_requests, commit = stack.commit, files = stack.files, check = check.name(), verdict, relied_on_job, relied_on_check, why, "stack_lander.gated");
        if check != StackGate::NamedTests {
            self.remember_the_verdict(stack, check, &gated);
        }
        if !matches!(gated, Gated::Stopped { .. }) {
            self.keep_the_tree_within_its_bound();
        }
        Ok(gated)
    }

    fn remember_the_verdict(&mut self, stack: &Stack, check: StackGate, gated: &Gated) {
        let branch_alone = stack.on.is_empty();
        match gated {
            Gated::NoVerdict { why } if branch_alone => {
                self.check_moved(Event::NoVerdictOnTheBranch, why);
            }
            Gated::Failed { .. } if branch_alone => {
                self.branch_gave_a_verdict(StackGate::Full);
                self.branch_failed_this_round = Some((stack.commit.clone(), check));
                self.holds_nothing_back_while_the_branch_fails(&stack.commit, check);
                self.forget_passes_ended_by_a_failure(stack, check);
            }
            Gated::Passed { .. }
                if !branch_alone
                    && check == StackGate::Full
                    && self.check.state() != State::INITIAL =>
            {
                self.check_moved(Event::Answered, "");
            }
            _ => {}
        }
        if let Gated::Passed { job } = *gated {
            let pass = Pass { by: check, job };
            raise(&mut self.passed_this_round, &stack.commit, pass);
            if check == StackGate::Quick {
                self.files_that_passed_quickly
                    .insert(stack.files.clone(), job);
            }
        }
        if let Some(pass) = gated.pass_of(check) {
            raise(&mut self.passed, &stack.commit, pass);
            self.holds_back_again_once_the_branch_passes(&stack.commit, pass.by);
            for passed in [check, pass.by] {
                self.failed.remove(&(passed, stack.files.clone()));
            }
        }
    }

    fn forget_passes_ended_by_a_failure(&mut self, stack: &Stack, failed: StackGate) {
        for passed in [&mut self.passed, &mut self.passed_this_round] {
            if pass_by(passed, &stack.commit, failed).is_some() {
                passed.remove(&stack.commit);
            }
        }
        if failed == StackGate::Quick {
            self.files_that_passed_quickly.remove(&stack.files);
        }
    }

    fn pushed(&self, base: &str, commit: &str) -> Result<bool, Error> {
        let tree = self.tree();
        let branch = &self.repo.branch;
        let only_over_its_base = format!("--force-with-lease=refs/heads/{branch}:{base}");
        let refspec = format!("{commit}:refs/heads/{branch}");
        let args = [
            "push",
            "-q",
            &only_over_its_base,
            &self.repo.remote,
            &refspec,
        ];
        let ran = self.git.ran(&tree, &args)?;
        if ran.code == Some(0) {
            return Ok(true);
        }
        if push_refused_for_a_moved_branch(&ran) {
            return Ok(false);
        }
        Err(crate::git::failed(&tree, &args, &ran).into())
    }

    fn send_back(
        &mut self,
        one: &Finished,
        base: &str,
        why: &str,
        output: &str,
    ) -> Result<(), Error> {
        let output = tail(&self.without_paths(output), LOG_TAIL_CHARS);
        let fence = fence_around(&output);
        let mut body = format!(
            "{}{base}{FAILED_THERE} ({why}), so this pull request did not land. What the gate printed:\n\n{fence}text\n{}\n{fence}",
            merged_onto_the_branch(one.head(), &self.repo.branch),
            output.trim_end()
        );
        if one.is_handed_over() {
            body.push_str("\n\n");
            body.push_str(&to_try_again("Push what mends it", one.number()));
        }
        let says = format!("The gate failed with this merged onto {}", self.repo.branch);
        let link = self.comment_and_fail(one, &body, &says)?;
        tracing::info!(name: "stack_lander.sent_back", pull_request = one.number(), head = one.head(), base, comment = link, "stack_lander.sent_back");
        self.sent_back.insert(one.key());
        self.no_longer_waits(&[one.number()]);
        Ok(())
    }

    fn send_back_unmerged(
        &mut self,
        one: &Finished,
        base: &str,
        refused: &Refused,
    ) -> Result<(), Error> {
        let onto = &self.repo.branch;
        let mut said = refused.conflicted.join("\n");
        if let Some(why) = &refused.why_unsettled {
            said.push_str("\n\n");
            said.push_str(&self.without_paths(why));
        }
        let fence = fence_around(&said);
        let body = format!(
            "This pull request did not land: {} conflicts with {onto} at {base} in\n\n{fence}text\n{said}\n{fence}\n\n{}",
            one.head(),
            to_try_again(
                &format!("Merge {onto} into its branch, push that"),
                one.number()
            )
        );
        let link = self.comment_and_fail(one, &body, &format!("Conflicts with {onto}"))?;
        tracing::info!(name: "stack_lander.sent_back", pull_request = one.number(), head = one.head(), base, conflicts = ?refused.conflicted, comment = link, "stack_lander.sent_back");
        self.sent_back.insert(one.key());
        self.no_longer_waits(&[one.number()]);
        Ok(())
    }

    fn comment_and_fail(&self, one: &Finished, body: &str, says: &str) -> Result<String, Error> {
        let root = &self.repo.root;
        let link = comment_on(&self.gh, root, one.number(), body)?;
        fail_on_head(&self.gh, root, one.head(), says, &link)?;
        Ok(link)
    }

    fn without_paths(&self, output: &str) -> String {
        let output = output.replace(&*self.tree().to_string_lossy(), ".");
        match &self.home {
            Some(home) => output.replace(&*home.to_string_lossy(), "~"),
            None => output,
        }
    }
}

pub(crate) fn comment_on(gh: &Gh, root: &Path, number: u64, body: &str) -> Result<String, Error> {
    let comments = format!("repos/{{owner}}/{{repo}}/issues/{number}/comments");
    let body = format!("body={}", written_by_wf(body));
    let link = gh.run(root, &["api", &comments, "-f", &body, "--jq", ".html_url"])?;
    if comment_of_link(&link).is_none() {
        return Err(Error::GhAnswer {
            asked: format!("api {comments}"),
            answer: link,
            why: String::from("it names no comment the unit could read"),
        });
    }
    Ok(link)
}

pub(crate) fn fail_on_head(
    gh: &Gh,
    root: &Path,
    head: &str,
    says: &str,
    link: &str,
) -> Result<(), Error> {
    gh.run(
        root,
        &[
            "api",
            &format!("repos/{{owner}}/{{repo}}/statuses/{head}"),
            "--silent",
            "-f",
            "state=failure",
            "-f",
            &format!("context={STACK_LANDER_STATUS}"),
            "-f",
            &format!("description={says}"),
            "-f",
            &format!("target_url={link}"),
        ],
    )?;
    Ok(())
}

fn is_a_work_tree(git: &Git, tree: &Path) -> Result<bool, Error> {
    let Ok(at) = tree.canonicalize() else {
        return Ok(false);
    };
    let top = git.ran(&at, &["rev-parse", "--show-toplevel"])?;
    Ok(top.code == Some(0) && Path::new(top.stdout.trim_end()) == at)
}

const MERGED: &str = "The stack lander merged ";
const FAILED_THERE: &str = ", and the gate failed there";

fn merged_onto_the_branch(head: &str, branch: &str) -> String {
    format!("{MERGED}{head} onto {branch} at ")
}

pub(crate) fn failed_on_the_branch(comment: &str) -> Option<&str> {
    let first = comment.lines().next()?;
    let (head, _) = first
        .strip_prefix(MERGED)?
        .split_once(FAILED_THERE)?
        .0
        .split_once(" onto ")?;
    Some(head)
}

pub(crate) fn failed_onto<'c>(comment: &'c str, head: &str, branch: &str) -> Option<&'c str> {
    let (base, _) = comment
        .strip_prefix(&merged_onto_the_branch(head, branch))?
        .split_once(FAILED_THERE)?;
    base.bytes()
        .all(|byte| byte.is_ascii_hexdigit())
        .then_some(base)
}

fn to_try_again(first: &str, number: u64) -> String {
    format!(
        "It was handed over from outside any unit, so no unit works on it. {first}, then hand it over again: call the tool `{}` with {number}, or run the factory's command `hand-over {number}`.",
        crate::HAND_OVER_TOOL
    )
}

fn halves_last_first(mut whole: Vec<Finished>) -> [Vec<Finished>; 2] {
    let second = whole.split_off(whole.len() / 2);
    [second, whole]
}

fn raise(passed: &mut BTreeMap<String, Pass>, commit: &str, pass: Pass) {
    let known = passed.entry(commit.to_owned()).or_insert(pass);
    if pass.by >= known.by {
        *known = pass;
    }
}

fn pass_by<'p>(
    passed: &'p BTreeMap<String, Pass>,
    commit: &str,
    check: StackGate,
) -> Option<&'p Pass> {
    passed.get(commit).filter(|pass| pass.by >= check)
}

fn numbers(on: &[Finished]) -> Vec<u64> {
    on.iter().map(Finished::number).collect()
}

pub fn fence_around(text: &str) -> String {
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    "`".repeat((longest + 1).max(3))
}

#[cfg(test)]
mod tests {
    use super::{Finished, fence_around};
    use crate::latest_checks::tests::{Expected, GATE, cases, listed};

    #[test]
    fn a_pull_request_is_finished_by_the_latest_run_of_each_workflows_job() {
        for (case, checks, expected) in cases() {
            let one: Finished = serde_json::from_value(listed(checks)).unwrap();
            assert_eq!(one.is_finished(GATE), expected == Expected::Lands, "{case}");
        }
    }

    #[test]
    fn output_that_holds_a_code_fence_is_fenced_by_a_longer_one() {
        assert_eq!(fence_around("plain `code`"), "```");
        assert_eq!(fence_around("```\ninner\n````"), "`````");
    }
}
