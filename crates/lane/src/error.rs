use std::path::PathBuf;

use crate::ending::EndedBy;
use crate::git::ToolError;
use tracker::Cause;

impl crate::Stop {
    pub(crate) fn cause(&self) -> Cause {
        match self {
            Self::Broken(error) => error.cause(),
            Self::FromAnotherBuild { .. } => Cause::AnotherBuild,
            Self::GatherFailed { cause, .. } => cause.clone(),
            Self::MissingCheckProgram(missing) => missing.cause(),
            Self::Diverged { .. } | Self::Previewed { .. } => Cause::Harness,
            Self::FenceLost { cause, .. } => cause.clone(),
            Self::ClaimLost => EndedBy::ClaimLost.into(),
            Self::Recalled | Self::CalledOff { .. } => EndedBy::CalledOff.into(),
            Self::ObserveFailed { .. } => EndedBy::ObserveFailed.into(),
            Self::PrepareFailed { .. } => EndedBy::PrepareFailed.into(),
            Self::NoProgram { .. } => EndedBy::NoProgram.into(),
            Self::PayloadMisfit(_) => EndedBy::PayloadMisfit.into(),
            Self::ValueRefused(_) => EndedBy::ValueRefused.into(),
            Self::ValueMisfit(_) => EndedBy::ValueMisfit.into(),
            Self::SessionsUsedUp(_) => EndedBy::SessionsUsedUp.into(),
            Self::AllowanceUsedUp(_) => EndedBy::AllowanceUsedUp.into(),
            Self::Suspended { .. } => EndedBy::Suspended.into(),
            Self::WaitRefused { .. } => EndedBy::WaitRefused.into(),
            Self::ChildRefused { .. } => EndedBy::ChildRefused.into(),
            Self::FenceLetGo { .. } => EndedBy::PullRequestClosed.into(),
            Self::OutsideScope { .. } => EndedBy::OutsideScope.into(),
        }
    }
}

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
    #[error("job {job} runs the same check on the same files, and this session waits for that one")]
    JoinedARun { job: i64 },
    #[error("another call of this session began a run under the same number: make the call again")]
    BegunMeanwhile,
    #[error("the job {name} already runs in this checkout as job {job}, and is not started twice")]
    RunsInTheCheckout { name: String, job: i64 },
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
    #[error(
        "{} may hold uncommitted work, but git no longer finds the repository it belongs to, so the work cannot be committed: run git worktree repair {} in the main checkout, or delete the folder if nothing in it is needed",
        path.display(),
        path.display()
    )]
    WorkOutOfReach { path: PathBuf },
    #[error("{} is not on the unit's branch {branch}: keep the work on {branch} before removing this work tree", path.display())]
    WorkOffBranch { path: PathBuf, branch: String },
    #[error(
        "nothing was removed, since this factory is in use: {}",
        crate::clean::listed(by)
    )]
    InUse { by: Vec<crate::clean::InTheWay> },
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
    #[error("the pattern {pattern:?} of the paths the check {check} covers does not parse: {why}")]
    BadCoveredPattern {
        check: String,
        pattern: String,
        why: String,
    },
    #[error("the pattern {pattern:?} of the files the fix {fix} takes does not parse: {why}")]
    BadFixPattern {
        fix: String,
        pattern: String,
        why: String,
    },
    #[error("the check by eye {check:?} lacks {needs}: give it to CheckByEye::new")]
    CheckByEyeLacks { check: String, needs: &'static str },
    #[error("the step {step:?} left to CI lacks {needs}: give it to LeftToCi::new")]
    LeftToCiLacks { step: String, needs: &'static str },
    #[error(
        "{name:?} is not a check of this factory that a person does by eye: it has {}. Name one with Factory::check_by_eye",
        if names.is_empty() { "none" } else { names }
    )]
    NoSuchCheckByEye { name: String, names: String },
    #[error("{} was not attached: {why}", file.display())]
    NotAPictureToAttach { file: PathBuf, why: String },
    #[error("nothing was attached: say in a line what the picture shows")]
    NothingSaidOfWhatItShows,
    #[error(
        "nothing was attached: no change in {} calls for the check {check:?}, which covers {covers}, so there is nothing a picture could show after it. Attach it in the checkout or work tree that holds the change, or as one from before",
        checkout.display()
    )]
    NoChangeToShowAfter {
        check: String,
        covers: String,
        checkout: PathBuf,
    },
    #[error("say in a sentence what you saw: the next session reads it")]
    NothingSaidOfWhatWasSeen,
    #[error(
        "nothing was kept: no change in {} calls for the check {check:?}, which covers {covers}. An answer counts for the files as they stand, so give it in the checkout or work tree that holds the change you looked at",
        checkout.display()
    )]
    CheckByEyeNotCalledFor {
        check: String,
        covers: String,
        checkout: PathBuf,
    },
    #[error(
        "the pattern {pattern:?} of the files that decide what the checks do does not parse: {why}"
    )]
    BadDecidingPattern { pattern: String, why: String },
    #[error("the pattern {pattern:?} of the paths that touch everything does not parse: {why}")]
    BadTouchesEverythingPattern { pattern: String, why: String },
    #[error(
        "the pattern {pattern:?} of the ignored files a build makes again does not parse: {why}"
    )]
    BadMadeAgainPattern { pattern: String, why: String },
    #[error(
        "cannot tell which work trees a process works in, so none is judged and nothing was removed: {why}"
    )]
    WhoWorksWhereUnread { why: String },
    #[error("{} is no work tree of this repository any more: {why}", path.display())]
    NotAWorkTreeOfThisRepository { path: PathBuf, why: String },
    #[error("the ignored files of the work tree {} could not all be removed, so the tree stays: {why}", path.display())]
    IgnoredFilesStay { path: PathBuf, why: String },
    #[error("cannot read which tests and rules the change since commit {since} loosened: {why}")]
    LoosenedNotRead { since: String, why: String },
    #[error(
        "the pattern {pattern:?} that names a check's failures does not parse: {why}. Give a regular expression matched against each line of the check's output, whose first group, or else whole match, names one failure"
    )]
    BadFailuresPattern { pattern: String, why: String },
    #[error(
        "the pattern {pattern:?} of the files the resolver {resolver} settles does not parse: {why}"
    )]
    BadResolverPattern {
        resolver: String,
        pattern: String,
        why: String,
    },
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
        "this factory pushes to the fork {fork}, and wf merges nothing into a project it may only read: open a pull request with cx.land_by_pull_request, not cx.land"
    )]
    LandsOnlyByPullRequest { fork: String },
    #[error(
        "the remote {fork} is a repository of {login}, the account that {project} belongs to as well, and GitHub cannot tell the two apart by account: name a fork that another account owns, or push to the project itself by naming no fork"
    )]
    ForkOfItsOwnAccount {
        fork: String,
        login: String,
        project: String,
    },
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
        "cx.measure_at was given the work tree on {branch}, and checking another commit out there would move that branch off its work: measure in the tree cx.workspace_at_tip makes, which is on no branch"
    )]
    MeasuresAwayFromItsBranch { branch: String },
    #[error(
        "the commits up to {head}, which a session brought into unit {unit}, conflict with {branch} in {files}: merge that commit into {branch}, then take the unit again"
    )]
    BroughtConflicts {
        unit: tracker::UnitId,
        head: String,
        branch: String,
        files: String,
    },
    #[error(
        "a session brought commits up to {head} into unit {unit}, but its program works in cx.workspace_at_tip, which is on no branch and would leave them out: hand the unit back, take it without bring_commits and merge that commit in its work tree"
    )]
    BroughtToNoBranch { unit: tracker::UnitId, head: String },
    #[error(
        "unit {unit} works on {branch} in a work tree of its own, and the operator's checkout {} is on {branch}, which wf never switches it off: switch that checkout to another branch or detach it (git -C {} switch --detach), then take the unit again",
        checkout.display(), checkout.display()
    )]
    OwnersCheckoutOnTheUnitsBranch {
        unit: tracker::UnitId,
        branch: String,
        checkout: PathBuf,
    },
    #[error(
        "this checkout holds work named in the old spelling \"task\", which no unit would find again: run these in {} before starting a lane or a lander\n{commands}",
        checkout.display()
    )]
    WorkUnderTheOldSpelling { checkout: PathBuf, commands: String },
    #[error(
        "the issue's branch {branch} moved {rounds} times while its claim was pushed, or the push kept failing: if the remote refuses pushes, fix that; otherwise the next take tries again. The last push said: {why}"
    )]
    FenceKeptMoving {
        branch: String,
        rounds: u32,
        why: String,
    },
    #[error(
        "{asked} got no answer from GitHub ({why}): nothing is wrong with the work, so the attempt does not count and the lanes wait before they claim again"
    )]
    Unanswered { asked: String, why: String },
    #[error("GitHub could not find issue {repo}#{issue}")]
    NoSuchIssue { repo: String, issue: u64 },
    #[error("nothing written to GitHub without confirmed write access to {repo} ({why}). Draft kept at {}", path.display())]
    DraftKept {
        repo: String,
        why: String,
        path: PathBuf,
        lookup_failed: bool,
    },
    #[error("{why}")]
    FenceLost { why: String },
    #[error("{why}")]
    FenceLetGo { why: String },
    #[error("{why}")]
    HolderNotAsked { why: String },
    #[error("gh {asked} answered {answer:?}, which is not what was asked for: {why}")]
    GhAnswer {
        asked: String,
        answer: String,
        why: String,
    },
    #[error(
        "wf cannot tell which GitHub account gh is signed in as, so it trusts no text from GitHub: {why}. Check `gh auth status` where the lanes run"
    )]
    SignedInUnknown { why: String },
    #[error(
        "wf cannot tell who wrote a text on GitHub, so it trusts none of the answer: {why}. Compare the fields gh returns with lane::words"
    )]
    WriterUnknown { why: String },
    #[error("{key} is held back: {why}")]
    IssueByOthers { key: String, why: String },
    #[error(
        "the log of job {job} is left out: another account started its run or its code came from a fork, so its output may hold their words"
    )]
    LogLeftOut { job: String },
    #[error("an issue is never merged: list issues with state open, closed or all")]
    IssuesDoNotMerge,
    #[error("{author:?} is no GitHub login: give author one login, such as octocat")]
    NotALogin { author: String },
    #[error(
        "pull request {number} changes no file {path:?}: ask with kind changes and its number alone for the files it changes"
    )]
    NotAChangedFile { number: u64, path: String },
    #[error(
        "no comment in the threads of pull request {number} is at {after:?}: give after as the last answer named it, or ask without it to start over"
    )]
    NoSuchThreadComment { number: u64, after: String },
    #[error("{why}")]
    BringsBack { why: String },
    #[error(
        "the pull request's branch {branch} moved {rounds} times while it was pushed: whoever else pushes to it, let them finish first"
    )]
    PullRequestBranchKeptMoving { branch: String, rounds: u32 },
    #[error(
        "pull request #{number} reports merge commit {commit} missing from {base} after {looks} checks. Check where the pull request merged before retrying"
    )]
    MergeMissingFromBase {
        number: u64,
        commit: String,
        base: String,
        looks: u32,
    },
    #[error("a lander for branch {branch} is already running here")]
    LanderTaken { branch: String },
    #[error("a lander for scope {scope} on branch {branch} is already running here")]
    ScopeLanderTaken { branch: String, scope: String },
    #[error("a stack lander for branch {branch} is already running here")]
    StackLanderTaken { branch: String },
    #[error(
        "another up is already holding claims here while it waits: let it finish, or stop it and lanes claim again"
    )]
    ClaimsAlreadyHeld,
    #[error(
        "no hold set by hand stands: there is nothing to go on from, and status says what else keeps lanes from claiming"
    )]
    NotHeldByHand,
    #[error("a claim hold was moved out of turn: {0}")]
    ClaimHoldIllegal(#[from] machines::Illegal),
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
    #[error("the unit was submitted, and a job starts for it only before that")]
    SubmittedMeanwhile,
    #[error("a review does not ask the operator: its verdict is pass or fix")]
    ReviewDoesNotAsk,
    #[error("{name:?} is not a check this session may run: run_check's check is one of: {names}")]
    NotMayRun { name: String, names: String },
    #[error("the check {name:?} names no package of this workspace: name one of {names}")]
    NoSuchPackage { name: String, names: String },
    #[error(
        "the check {check} is to run for each package, and its command has no place for one: write {} or {} where its name or its folder belongs",
        crate::PACKAGE_PLACE,
        crate::DIRECTORY_PLACE
    )]
    NoPlaceForAPackage { check: String },
    #[error(
        "the check {check} is to run only when it is ready, and what tells so is refused: {why}"
    )]
    BadReadiness { check: String, why: String },
    #[error("the check {name} takes no target: call run_check with its name alone")]
    CheckTakesNoTarget { name: String },
    #[error("the check {name} was not started on that target: {why}")]
    CheckTargetRefused { name: String, why: String },
    #[error("the check {name} needs a target: call run_check with one, {takes}")]
    CheckNeedsATarget { name: String, takes: String },
    #[error("the check {name} gave no verdict and did not run: {why}")]
    CheckTargetsUnread { name: String, why: String },
    #[error(
        "the check {name} runs only on a target, and failed_before compares only runs of a whole check, so nothing was looked up or run: read in the output of the run that failed what failed there"
    )]
    NotComparedOnATarget { name: String },
    #[error("{pattern:?} is no glob of targets: {why}")]
    BadTargetPattern { pattern: String, why: String },
    #[error(
        "the check {name} was not started on {target:?}: the factory turned that target into no arguments, which would run the whole check: call run_check with no target for that"
    )]
    CheckTargetIsTheWhole { name: String, target: String },
    #[error(
        "run_check's directory is a work tree of this repository in which no unit is worked, and {} is not one: give one of {trees}",
        given.display()
    )]
    NotATreeToCheck { given: PathBuf, trees: String },
    #[error("{name:?} is not a job this session may start: start_job's name is one of: {names}")]
    NotMayStart { name: String, names: String },
    #[error(
        "the fix {fix} was not started: it is given files, and this change touches none that it takes and the check {check} covers. If the check failed on a file outside the change, look at its output"
    )]
    NoFileToFix { fix: String, check: String },
    #[error("{name:?} is not a dev server this factory names: name one of {names}")]
    NotADevServer { name: String, names: String },
    #[error(
        "the dev server {name} was not started: its last run, job {job}, was told to stop and has not ended yet. Ask again in a moment"
    )]
    DevServerStillStops { name: String, job: i64 },
    #[error(
        "the dev server {server} was not started: {holder} listens on port {port}, which this checkout keeps for it ({env}). End that process and start again. Only if the port may change, start with --replace-held-port, or replace_held_port in the tool dev_server: an open browser tab still points at {port}"
    )]
    PortHeld {
        server: String,
        env: String,
        port: u16,
        holder: os::PortHolder,
    },
    #[error(
        "the dev server {server} was not started: no port from {first} to {last} is free for {env}. {}. Remove a checkout nobody needs, or give the server a wider range in the factory",
        held.join("; ")
    )]
    NoFreePort {
        server: String,
        env: String,
        first: u16,
        last: u16,
        held: Vec<String>,
    },
    #[error(
        "the dev server {server} was not started: which ports other programs hold could not be read: {why}"
    )]
    PortsUnread { server: String, why: String },
    #[error("no dev server {name} runs in {}: {running}", checkout.display())]
    NoDevServerRunsThere {
        name: String,
        checkout: PathBuf,
        running: String,
    },
    #[error("job {job} was not started by this session: the jobs it started are {started}")]
    NotStartedBySession { job: i64, started: String },
    #[error(
        "job {job} is not this session's to stop: {why}. Call `job` with neither id nor name for the jobs this session started"
    )]
    NotThisSessionsToStop { job: i64, why: String },
    #[error(
        "waits names the job to wait on: submit it with that job's id, one of the jobs this session started"
    )]
    WaitsWithoutAJob,
    #[error(
        "fix takes its findings one by one: submit at least one, and give each its words: where, what is wrong, and why"
    )]
    FixWithoutFindings,
    #[error(
        "no review has the id {review}: submit with the command or tool the review's prompt names"
    )]
    NoSuchReview { review: i64 },
    #[error(
        "this session has no request {request} for a person to run a command: use the number the answer to the request gave"
    )]
    NoSuchPersonCommand { request: i64 },
    #[error(
        "nothing changed, since a request runs at most once and request {request} is past that: {stands}"
    )]
    PersonCommandStands { request: i64, stands: String },
    #[error("a person is asked with a command and a reason, and the {what} is blank")]
    PersonCommandLacks { what: &'static str },
    #[error(
        "the {what} holds {hidden}, which a terminal does not show as it is, and a person must see all they say yes to: leave it out, and put a command of several lines in a script"
    )]
    PersonCannotSee { what: &'static str, hidden: String },
    #[error("the review {review} is over ({state}), so nothing was recorded: stop now")]
    ReviewIsOver { review: i64, state: &'static str },
    #[error(
        "fix asks for something: give at least one finding, with its file and one sentence on what is wrong and why, or answer an earlier finding with still_open"
    )]
    FixAsksForNothing,
    #[error(
        "a finding needs both its file and a sentence on what is wrong and why, and one of these lacks one: nothing was recorded"
    )]
    BlankFinding,
    #[error(
        "pass says the work is right as it is, and an earlier finding is answered still_open: submit fix, or settle it"
    )]
    PassLeavesAFindingOpen,
    #[error(
        "nothing was recorded, because these earlier findings have no answer: {left}. Answer each by its number, settled or still_open with a reason, and submit again. Until then the review has no verdict"
    )]
    FindingsNotAnswered { left: String },
    #[error(
        "this review was not given a finding {number} to answer: those it was given are {given}. Nothing was recorded"
    )]
    FindingNotGiven { number: i64, given: String },
    #[error("the finding {number} has two answers: give it one. Nothing was recorded")]
    FindingAnsweredTwice { number: i64 },
    #[error("say of the finding {number} why, in a sentence: nothing was recorded")]
    FindingWithoutReason { number: i64 },
    #[error("no review has a finding {number}")]
    NoSuchFinding { number: i64 },
    #[error("the finding {number} is settled already: nothing was recorded")]
    FindingIsSettled { number: i64 },
    #[error(
        "the finding {number} is not one left to settle on this branch in this work tree: those are {here}. Nothing was recorded"
    )]
    NoFindingToClaim { number: i64, here: String },
    #[error(
        "this session already submitted {first}, and the lane {acted}: a second submit is refused and nothing was recorded, so stop now"
    )]
    SubmittedAlready { first: String, acted: &'static str },
    #[error(
        "done is not recorded yet: this session has not called {tools}, which is asked for once before done. This submit does not count and the session goes on: ending it here would leave the work not handed in. Call it now, then submit done again with the same report. Submitting done again without it ends the session all the same"
    )]
    AskedToCallFirst { tools: String },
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
        self.is_the_stores_own_trouble()
            || matches!(self, Error::Tool(error) if error.says_nothing_about_the_work())
            || matches!(self, Error::Unanswered { .. })
    }

    pub fn unanswered(&self) -> Option<String> {
        match self {
            Error::Tool(error) => error.unanswered(),
            Error::Unanswered { why, .. } => Some(why.clone()),
            _ => None,
        }
    }

    pub(crate) fn is_a_failed_github_call(&self) -> bool {
        match self {
            Error::Tool(error) => error.is_a_failed_github_call(),
            Error::GhAnswer { .. } | Error::SignedInUnknown { .. } | Error::Unanswered { .. } => {
                true
            }
            _ => false,
        }
    }

    pub fn is_the_stores_own_trouble(&self) -> bool {
        self.sqlite_code()
            .is_some_and(|code| THE_STORES_OWN_TROUBLE.contains(&code))
    }

    pub(crate) fn cause(&self) -> Cause {
        if self.is_the_stores_own_trouble() {
            return Cause::StoreLock;
        }
        if self.is_githubs_rate_limit() {
            return Cause::GithubRateLimit;
        }
        if self.unanswered().is_some() {
            return Cause::Network;
        }
        if self.sqlite_code() == Some(rusqlite::ErrorCode::DiskFull) {
            return Cause::Disk;
        }
        match self {
            Self::Tool(ToolError::SignIn { .. }) => Cause::ProviderSignIn,
            Self::StepFromAnotherBuild { .. } => Cause::AnotherBuild,
            Self::BringsBack { .. } => Cause::brings_back(),
            Self::Jobs(jobs::Error::NoRoom(room)) if room.room.disk.refuses() => Cause::Disk,
            Self::Io { source, .. } | Self::Tool(ToolError::Spawn { source, .. })
                if matches!(
                    source.kind(),
                    std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
                ) =>
            {
                Cause::Disk
            }
            Self::Tool(ToolError::Failed { stderr, .. }) if crate::outage::unreached(stderr) => {
                Cause::Network
            }
            Self::Tool(ToolError::Failed { stderr, .. })
                if stderr.contains("No space left on device") =>
            {
                Cause::Disk
            }
            _ => Cause::Harness,
        }
    }

    fn sqlite_code(&self) -> Option<rusqlite::ErrorCode> {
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
            if code.is_some() {
                return code;
            }
            at = error.source();
        }
        None
    }
}
