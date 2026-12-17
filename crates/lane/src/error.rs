use std::path::PathBuf;

use crate::git::ToolError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Worker(String),
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Jobs(#[from] jobs::Error),
    #[error(transparent)]
    Tracker(#[from] tracker::Error),
    #[error(transparent)]
    Store(#[from] store::Error),
    #[error(transparent)]
    Cache(cache::Error),
    #[error(transparent)]
    BuildUnread(#[from] os::BuildUnread),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("cannot write a step's record as JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cannot {what} {}: {source}", path.display())]
    Io {
        what: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "jobs {jobs:?} of this attempt still ran after they were stopped, so the work tree is left as it is for tidy, which keeps its work once they end"
    )]
    StillRunning { jobs: Vec<i64> },
    #[error(
        "step {effect} was begun by {began_by}, and this server is wf build {build}, which {why}: a session's tools are served only by a wf build that reads its step as written, so this server does not start. End this session, start every lane and session from one wf build, then requeue the unit"
    )]
    StepFromAnotherBuild {
        effect: i64,
        began_by: String,
        build: String,
        why: String,
    },
    #[error("step {effect}: column {column} holds {value:?}, which is not a valid value")]
    Corrupt {
        effect: i64,
        column: &'static str,
        value: String,
    },
    #[error("candidate {candidate}: column {column} holds {value:?}, which is not a valid value")]
    CorruptCandidate {
        candidate: i64,
        column: &'static str,
        value: String,
    },
    #[error(
        "a keeper's job sits in seat {seat}, a scope lander's seat that no scope was given: the scope_seat table lost a row, so restore the state database from a copy"
    )]
    SeatWithoutScope { seat: u32 },
    #[error("the pattern {pattern:?} of what a unit may change does not parse: {why}")]
    BadPattern { pattern: String, why: String },
    #[error(
        "the pattern {pattern:?} that names a check's failures does not parse: {why}. Give a regular expression matched against each line of the check's output, whose first group, or else whole match, names one failure"
    )]
    BadFailuresPattern { pattern: String, why: String },
    #[error("the pattern {pattern:?} of what a check reads does not parse: {why}")]
    BadReadPattern { pattern: String, why: String },
    #[error(
        "a check sees {path:?}, which is neither absolute nor under ~/: name the path a keyed step may read outside its tree in full"
    )]
    BadSeenPath { path: String },
    #[error(
        "a check sees {path}, and {} does not exist here: make it, or take it out of the check's sees",
        at.display()
    )]
    SeenMissing { path: String, at: PathBuf },
    #[error(
        "the keyed tree would write {path:?} through {through}, which is not a folder of the tree: the commit's tree is malformed, so fix it with git fsck before the check can run"
    )]
    WritesOutsideTree { path: String, through: String },
    #[error(
        "{cycle}: a build cannot use a build that uses it, so break the cycle or give the builds different names"
    )]
    BuildUsesItself { cycle: String },
    #[error(
        "two different builds named {name} are used by one step: give each build a name of its own, or use the same build in both places"
    )]
    TwoBuildsOfOneName { name: String },
    #[error("the pattern {pattern:?} of what a build keeps does not parse: {why}")]
    BadKeepsPattern { pattern: String, why: String },
    #[error(
        "a build that keeps no pattern keeps nothing: give it at least one pattern of the files it keeps"
    )]
    KeepsNothing,
    #[error("a keyed check cannot run inside the fence outside its tree: {why}")]
    CannotFence { why: String },
    #[error("preparing the check's tree {} failed: {why}", tree.display())]
    PrepareFailed { tree: PathBuf, why: String },
    #[error(
        "the factory's scopes ({names}) have none named \"shared\": add one with .scope(Scope::shared(patterns)), for the changes no unit scope owns"
    )]
    NoSharedScope { names: String },
    #[error(
        "Scope::shared was given more than once: a factory has one shared scope, so put all its patterns and checks in one"
    )]
    SharedScopeTwice,
    #[error("two scopes are named {name:?}: give each scope a name of its own")]
    ScopeNamedTwice { name: String },
    #[error(
        "the scope name {name:?} is not made of a-z, 0-9, _ and -: rename it, since the name also names its lander"
    )]
    BadScopeName { name: String },
    #[error(
        "unit {unit}'s scope_of named {named:?}, which is no scope of this factory: scope_of returns one of {names}, and the harness never guesses a unit's scope"
    )]
    UnknownScope {
        unit: tracker::UnitId,
        named: String,
        names: String,
    },
    #[error("no scope of this factory is named {named:?}: its scopes are {names}")]
    NoScopeNamed { named: String, names: String },
    #[error(
        "this factory has scopes, and each has a lander of its own: start the lander with --scope and one of {names}"
    )]
    LanderNeedsScope { names: String },
    #[error(
        "this factory defines no scopes, so its one lander lands every candidate: start it without --scope (it was given {scope:?})"
    )]
    LanderScopeWithoutScopes { scope: String },
    #[error("a landing moved against its machine: {0}")]
    LandingIllegal(machines::Illegal),
    #[error(
        "a factory with scopes lands each unit through its scope's lander: call cx.hand_off, not {called}, under a claim"
    )]
    LandsThroughItsScope { called: &'static str },
    #[error(
        "unit {unit} starts from commit {commit}, which is not in the checkout: fetch it, or drop the unit and add it again with a --from that resolves here"
    )]
    StartMissing {
        unit: tracker::UnitId,
        commit: String,
    },
    #[error(
        "unit {unit} attempt {attempt} asked for {asked} after {made}: both make the attempt's one work tree, so an attempt calls one of cx.workspace and cx.workspace_at_tip, never both"
    )]
    TreesMixed {
        unit: tracker::UnitId,
        attempt: u32,
        asked: &'static str,
        made: &'static str,
    },
    #[error(
        "the session's checkout {} keeps its git objects in {checkout_objects}, not in the factory's {factory_objects}, so the harness could not judge or land its commits: take the unit from a worktree of the factory's checkout {}",
        checkout.display(), factory.display()
    )]
    NotTheFactorysObjects {
        checkout: PathBuf,
        checkout_objects: String,
        factory: PathBuf,
        factory_objects: String,
    },
    #[error(
        "unit {unit} attempt {attempt} works in {}, the checkout of the session {holder}, and this server for that session runs in {}: start the session's server in the checkout it took the unit in",
        recorded.display(), checkout.display()
    )]
    SessionMovedCheckout {
        unit: tracker::UnitId,
        attempt: u32,
        holder: String,
        recorded: PathBuf,
        checkout: PathBuf,
    },
    #[error(
        "this checkout holds work named in the old spelling \"task\", which no unit would find again: run these in {} before starting a lane or a lander\n{commands}",
        checkout.display()
    )]
    WorkUnderTheOldSpelling { checkout: PathBuf, commands: String },
    #[error(
        "unit {unit} cannot start from {branch} in {}: it is {ahead} commits ahead of {upstream}, and those would ride into the unit's work. Push or move them first, or work the unit on a branch of its own",
        checkout.display()
    )]
    SessionAheadOfFactory {
        unit: tracker::UnitId,
        branch: String,
        upstream: String,
        ahead: String,
        checkout: PathBuf,
    },
    #[error(
        "unit {unit} cannot be worked on the branch {branch} of {}: unit {other} worked there and is not done, and a unit's pull request opens from its branch. Switch this checkout to a new branch, or work unit {unit} in a new thread",
        checkout.display()
    )]
    SessionBranchInUse {
        unit: tracker::UnitId,
        other: tracker::UnitId,
        branch: String,
        checkout: PathBuf,
    },
    #[error(
        "the claim on a GitHub issue cannot start from {branch} in {}: it is {ahead} commits ahead of {upstream}, and those would ride into the issue's pull request. Push or move them first, or take the issue from a worktree on a branch of its own",
        tree.display()
    )]
    TreeAheadOfFactory {
        tree: PathBuf,
        branch: String,
        upstream: String,
        ahead: String,
    },
    #[error(
        "the work tree {} cannot be switched onto {branch}: its head {head} is not in the history of the branch's tip {tip}, so switching would leave its commits behind. Push them to {branch} or move them onto it, then take the unit again",
        tree.display()
    )]
    TreeNotUnderFence {
        tree: PathBuf,
        branch: String,
        head: String,
        tip: String,
    },
    #[error(
        "the issue's branch {branch} moved {rounds} times while its claim was pushed, or the push kept failing (see fence.push_refused in the log): if the remote refuses pushes, fix that; otherwise the next take tries again"
    )]
    FenceKeptMoving { branch: String, rounds: u32 },
    #[error(
        "the work tree {} holds {commit}, another unit's claim on {other}, since {upstream}, and a claim on top of it would carry that unit's work into this one's pull request: put the tree on the factory branch's tip first (git -C {} switch --detach {upstream}), then take the unit again",
        tree.display(),
        tree.display()
    )]
    TreeHoldsAnotherClaim {
        tree: PathBuf,
        commit: String,
        other: String,
        upstream: String,
    },
    #[error("{why}")]
    FenceLost { why: String },
    #[error("{why}")]
    FenceLetGo { why: String },
    #[error("gh {asked} answered {answer:?}, which is not what was asked for: {why}")]
    GhAnswer {
        asked: String,
        answer: String,
        why: String,
    },
    #[error(
        "the pull request's branch {branch} moved {rounds} times while it was pushed: whoever else pushes to it, let them finish first"
    )]
    PullRequestBranchKeptMoving { branch: String, rounds: u32 },
    #[error("a lander for branch {branch} is already running here")]
    LanderTaken { branch: String },
    #[error("a lander for scope {scope} on branch {branch} is already running here")]
    ScopeLanderTaken { branch: String, scope: String },
    #[error("a lane named {holder} is already running here")]
    NameTaken { holder: String },
    #[error(
        "the program returned Stop::Suspended ({on}) though no wait suspended its unit: only cx.wait_on suspends, so pass its error up with ?"
    )]
    SuspendedWithoutWaiting { on: String },
    #[error("a landing starts no job: start it before handing the candidate off")]
    LandingStartsNoJob,
    #[error("only a landing has a tree to land: a lane's program works in cx.workspace()")]
    NoLandingToWorkIn,
    #[error(
        "a landing works in the candidate it lands: call cx.workspace_to_land(), not cx.{asked}(), which builds a claim's tree"
    )]
    LandingWorksInItsCandidate { asked: &'static str },
    #[error("this session's unit has moved on: nothing was recorded")]
    MovedOn,
    #[error("a review does not ask the owner: its verdict is pass or fix")]
    ReviewDoesNotAsk,
    #[error("{name:?} is not a check this session may run: run_check's check is one of: {names}")]
    NotMayRun { name: String, names: String },
    #[error("{name:?} is not a job this session may start: start_job's name is one of: {names}")]
    NotMayStart { name: String, names: String },
    #[error("job {job} was not started by this session: the jobs it started are {started}")]
    NotStartedBySession { job: i64, started: String },
    #[error(
        "waits names the job to wait on: submit it with that job's id, one of the jobs this session started"
    )]
    WaitsWithoutAJob,
    #[error(
        "this session already submitted {first}, and the lane {acted}: a second submit is refused and nothing was recorded, so stop now"
    )]
    SubmittedAlready { first: String, acted: &'static str },
    #[error("{outcome} is not how a {step} ends: submit one of {offered}")]
    NotThisStepsOutcome {
        outcome: &'static str,
        step: &'static str,
        offered: String,
    },
    #[error(
        "cannot rebase {} onto the branch's tip. Finish any rebase and commit or set aside changes before calling cx.rebase_onto_tip",
        path.display()
    )]
    NotReadyToRebase { path: PathBuf },
    #[error(
        "cannot land from {}: the work tree must be clean and at {checked}, and it is at {head}{}",
        path.display(),
        if *clean { "" } else { " with changes" }
    )]
    NotLandable {
        path: PathBuf,
        head: String,
        clean: bool,
        checked: String,
    },
}

impl From<cache::Error> for Error {
    fn from(error: cache::Error) -> Error {
        match error {
            cache::Error::Store(error) => Error::Store(error),
            cache::Error::Sqlite(error) => Error::Sqlite(error),
            error => Error::Cache(error),
        }
    }
}

const THE_STORES_OWN_TROUBLE: [rusqlite::ErrorCode; 2] = [
    rusqlite::ErrorCode::DatabaseBusy,
    rusqlite::ErrorCode::DatabaseLocked,
];

impl Error {
    pub fn is_githubs_rate_limit(&self) -> bool {
        matches!(self, Error::Tool(ToolError::RateLimited { .. }))
    }

    pub fn says_nothing_about_the_work(&self) -> bool {
        self.is_the_stores_own_trouble() || self.is_githubs_rate_limit()
    }

    pub fn is_the_stores_own_trouble(&self) -> bool {
        let mut at: Option<&(dyn std::error::Error + 'static)> = Some(self);
        while let Some(error) = at {
            let code = error
                .downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code)
                .or_else(|| {
                    error
                        .downcast_ref::<rusqlite::ffi::Error>()
                        .map(|failure| failure.code)
                });
            if code.is_some_and(|code| THE_STORES_OWN_TROUBLE.contains(&code)) {
                return true;
            }
            at = error.source();
        }
        false
    }
}
