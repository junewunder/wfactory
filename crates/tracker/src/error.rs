use machines::Illegal;
use machines::unit::State;

use crate::{
    CandidateId, LABEL_NAME_RULE, OPTION_KEY_RULE, On, QUESTION_NAME_RULE, QuestionId, QuestionRef,
    SCHEDULE_NAME_RULE, UnitId,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot encode or decode an attempt cause: {0}")]
    Cause(#[from] serde_json::Error),
    #[error(
        "resize needs the same open run and lane count, before its stop time, with at least one lane and no explicit lane kinds. Check status and use up --kind for mixed runs"
    )]
    Resize,
    #[error(
        "{0:?} cannot act for the operator: --by takes a name with no spaces that is not a lane's, the lander's or another part of wf's, such as overseer-2"
    )]
    BadActingName(String),
    #[error(
        "{0} acts for the operator, so say why: give --note a reason that is not empty. Nothing was changed"
    )]
    ActingWithoutReason(String),
    #[error(transparent)]
    NotGranted(#[from] crate::NotGranted),
    #[error(
        "{0} may not drop a unit while no run is open: a `drop` grant holds only for its own run. Nothing was changed. Leave the drop to the operator"
    )]
    DropWithNoRunOpen(String),
    #[error(
        "only the operator grants, and {0} acts for the operator: ask the operator to run grant without --by. Nothing was granted"
    )]
    OnlyTheOwnerGrants(String),
    #[error("a grant needs a reason: give --note one that is not empty. Nothing was granted")]
    GrantWithoutReason,
    #[error(
        "run {0} has ended, so a grant in it would allow nothing: grant in the open run, which status shows"
    )]
    GrantInEndedRun(crate::RunId),
    #[error("the grant kept under {key} holds {value:?}, which cannot be read: {why}")]
    CorruptGrant {
        key: String,
        value: String,
        why: serde_json::Error,
    },
    #[error("line {line}: {fault}")]
    InPlan {
        line: usize,
        fault: Box<crate::PlanFault>,
    },
    #[error("unit {0}: no such unit")]
    NoSuchUnit(UnitId),
    #[error("{table}.{column} holds {value}, which is not a time")]
    CorruptTime {
        table: &'static str,
        column: &'static str,
        value: i64,
    },
    #[error(
        "{0:?} is not a news cursor: pass back the cursor the last news printed, three numbers joined by dots such as 4812.7.1765500000000"
    )]
    NotACursor(String),
    #[error(
        "news up to {at} cannot be read yet: what happened by then may still be being written, so give a time at least {} seconds before now, {now}",
        crate::SETTLED_AFTER.as_secs()
    )]
    NewsNotSettled {
        at: jiff::Timestamp,
        now: jiff::Timestamp,
    },
    #[error("a unit needs a title that is not empty")]
    EmptyTitle,
    #[error("a unit needs a kind that is not empty")]
    EmptyKind,
    #[error(
        "a unit starts from a full commit id, 40 or 64 lowercase hex digits, and {0:?} is not one: resolve it in the checkout first"
    )]
    NotACommitId(String),
    #[error("a unit's key names what it is about, such as mage/fireball, and cannot be empty")]
    EmptyKey,
    #[error("{0:?} is not a label name: {LABEL_NAME_RULE}")]
    BadLabelName(String),
    #[error(
        "the outside item {key} would be a unit labelled [{labels}], which this lane's labels ({filter}) refuse, so the lane would hand it back at once: give its Outside a label the lane takes, or run the lane with other labels"
    )]
    OutsideLabels {
        key: String,
        labels: String,
        filter: String,
    },
    #[error(
        "unit {id} holds no GitHub issue's fence, so it has no pull request to record: only a unit taken through Issues::take_first has one"
    )]
    NoFence { id: UnitId },
    #[error(
        "the store has no branch tag, which names its units' branches: open it with this version of wf, which adds one when it migrates the store"
    )]
    NoBranchTag,
    #[error(
        "unit {id} is {state}, so its title and body stay as they are and nothing was changed: {}",
        crate::edits::instead_of_an_edit(*id, *state)
    )]
    TextInUse { id: UnitId, state: State },
    #[error(
        "unit {id} is {state}, so it was not requeued and nothing was changed: {}",
        crate::requeues::instead_of_a_requeue(*id, *state)
    )]
    NotRequeued { id: UnitId, state: State },
    #[error(transparent)]
    Illegal(#[from] Illegal),
    #[error("unit {id}: attempt {attempt} no longer holds it (now at attempt {current}, {state})")]
    Stale {
        id: UnitId,
        attempt: u32,
        current: u32,
        state: State,
    },
    #[error("unit {id}: attempt {attempt} was called off, so it goes no further: {why}")]
    CalledOff {
        id: UnitId,
        attempt: u32,
        why: String,
    },
    #[error("unit {id}: column {column} holds {value:?}, which is not a valid value")]
    Corrupt {
        id: UnitId,
        column: &'static str,
        value: String,
    },
    #[error("the lease length must be positive and fit in a timestamp, got {ttl}")]
    BadTtl { ttl: jiff::SignedDuration },
    #[error("unit {id}: entering claimed by {event} needs a holder and a lease")]
    ClaimWithoutLease {
        id: UnitId,
        event: machines::unit::Event,
    },
    #[error("unit {id}: entering {state} by {event} needs a candidate")]
    LandingWithoutCandidate {
        id: UnitId,
        event: machines::unit::Event,
        state: State,
    },
    #[error("unit {id}: candidate {candidate} is no longer being landed (the unit is {state})")]
    NotLanding {
        id: UnitId,
        candidate: CandidateId,
        state: State,
    },
    #[error("run {0}: no such run")]
    NoSuchRun(crate::RunId),
    #[error("no run is open: start one with up --lanes N")]
    NoOpenRun,
    #[error(
        "run {run} already stops, since {until}, so its lanes finish no more than its grace allows: up brings it back, and down --once-landed then lets what is in flight land"
    )]
    AlreadyStopping {
        run: crate::RunId,
        until: jiff::Timestamp,
    },
    #[error(
        "{0:?} is not a goal lane's name: use lowercase letters, digits and dashes, such as trim-tests"
    )]
    BadGoalLaneName(String),
    #[error(
        "{0:?} is not a goal: give one line that says what the lane is to reach, such as \"a full check's tests take under 1475 processor seconds\""
    )]
    BadGoal(String),
    #[error(
        "a goal is kept with its reason, so whoever finds a better one knows what this one was for: add --note WHY"
    )]
    GoalWithoutReason,
    #[error("run {0} has reached its stop time, so a new lane would take nothing: run up first")]
    GoalLaneAfterStopTime(crate::RunId),
    #[error(
        "run {run} already has a goal lane {name}: give another name, or change its goal with goal-lane goal {name} GOAL --note WHY"
    )]
    GoalLaneExists { run: crate::RunId, name: String },
    #[error("a setting is kept with its reason: add --note WHY")]
    SettingWithoutReason,
    #[error(
        "{0:?} is no model's name: give it as the worker's program takes it, in one word that does not start with a dash"
    )]
    BadModelName(String),
    #[error(
        "unit {id} is {state} and starts no more sessions, so a setting for it would do nothing"
    )]
    SettingForEndedUnit {
        id: crate::UnitId,
        state: machines::unit::State,
    },
    #[error("nothing was cleared: what is set for {place} is {set}")]
    NothingSet {
        place: crate::SettingPlace,
        set: String,
    },
    #[error("the setting {key} holds {value:?}, which cannot be read: {why}")]
    CorruptSetting {
        key: String,
        value: String,
        why: serde_json::Error,
    },
    #[error("{0} has passed: plan a command for a time to come, or run it now without at")]
    PlannedForThePast(jiff::Timestamp),
    #[error("there is no planned command {0}: at list shows them")]
    NoSuchPlannedCommand(i64),
    #[error(
        "planned command {id} is {state}, so there is nothing left to cancel: only one that has not started can be"
    )]
    NotToBeCancelled {
        id: i64,
        state: machines::planned_command::State,
    },
    #[error(
        "planned command {id} is {state}, so there is nothing to dismiss: only one that failed or was missed can be, and at cancel takes back one that has not started"
    )]
    NotToBeDismissed {
        id: i64,
        state: machines::planned_command::State,
    },
    #[error("planned command {id}: its record holds {value:?}, which is not a valid value")]
    CorruptPlannedCommand { id: i64, value: String },
    #[error("{0:?} holds no word to search for: give at least one with a letter or a digit in it")]
    NoWordToFind(String),
    #[error("a message to a session needs a text that is not empty")]
    EmptyMessage,
    #[error(
        "the message is {bytes} bytes long, and a session is told at most {} at once: put the rest in a file and name it",
        crate::LONGEST_MESSAGE_BYTES
    )]
    MessageTooLong { bytes: usize },
    #[error(
        "unit {id} has no session running to tell (it is {state}), and nothing was kept. Use tracker note {id} TEXT instead: its next attempt gets that, and it is taken once no lane works on the unit"
    )]
    NoSessionToTell {
        id: UnitId,
        state: machines::unit::State,
    },
    #[error("message {id} to a session: its record holds {value:?}, which is not a valid value")]
    CorruptToldMessage { id: i64, value: String },
    #[error("message {id} for the operator: its {column} is {value:?}, which is not a valid value")]
    CorruptMessage {
        id: i64,
        column: &'static str,
        value: String,
    },
    #[error("run {run} has no goal lane {name}; its goal lanes: {has}")]
    NoSuchGoalLane {
        run: crate::RunId,
        name: String,
        has: String,
    },
    #[error(
        "an exemption is shown with its reason, so others know when to take it back: add --note WHY"
    )]
    ExemptionWithoutReason,
    #[error(
        "{key} is already exempt from the factory's hold, by {}: {why}. Take that back first with `tracker unexempt {key}` to give another reason", crate::actor_in_words(.by)
    )]
    AlreadyExempt {
        key: String,
        by: String,
        why: String,
    },
    #[error("{title:?} (unit {id}) is done, so no lane would take it: there is nothing to exempt")]
    ExemptsNothing { id: UnitId, title: String },
    #[error("{key} is not exempt from the factory's hold; what is exempt: {has}")]
    NotExempt { key: String, has: String },
    #[error("{key} has no unit and is not parked; the issues parked here: {parked}")]
    IssueNotParked { key: String, parked: String },
    #[error("{key} is recorded for a wish that no session began to file")]
    WishNotBegun { key: String },
    #[error(
        "unit {0} stays parked until `tracker unpark {0}`: --for is only for an issue that has no unit yet, so park it without --for"
    )]
    UnitParkedForALength(UnitId),
    #[error(
        "nobody attends run {run} yet, and a wait never makes an overseer: run `attend {name}` first, then wait again"
    )]
    NobodyAttends { run: crate::RunId, name: String },
    #[error(
        "something that waits has the highest priority there is, so nothing can go above it: lower that one first with `tracker prioritize UNIT PRIORITY`"
    )]
    NoPriorityIsHigher,
    #[error(
        "up started nothing: run {0} is open, and --like-last starts a run like the last one only when none is. To change run {0}, leave --like-last out. To start again, end it with down and wait until status says it has ended"
    )]
    LikeLastBesideAnOpenRun(crate::RunId),
    #[error(
        "up started nothing: no run has ended here yet, so there is no last run for --like-last to start from. Start one with up --lanes N"
    )]
    NoRunToStartLike,
    #[error(
        "up started nothing: another run started and ended since up read run {0}, so run {0} is no longer the last one. Run up again"
    )]
    NoLongerTheLastRun(crate::RunId),
    #[error("no run is open, so up needs --lanes N to start one")]
    FirstUpNeedsLanes,
    #[error(
        "--mine cannot limit any lane in this run. Declare a lane with Factory::issue_lane and select it with --kind, or use --mine=false"
    )]
    MineNeedsIssueLane,
    #[error(
        "run {0} stopped while up waited: its stop time passed or someone ran down, so up moved nothing and the run stays stopped. To start it again, run up again"
    )]
    RunStoppedInTheWait(crate::RunId),
    #[error(
        "unit {unit} was taken after up replayed what is in flight, so up has not seen what the move does to it and moved nothing: replay again, then move"
    )]
    TakenSinceTheReplay { unit: UnitId },
    #[error(
        "the stop time {0} passed before up could move the lanes, so up moved nothing. Run up again with a later --until"
    )]
    StopTimePassedInTheWait(jiff::Timestamp),
    #[error("run {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptRun {
        id: crate::RunId,
        column: &'static str,
        value: String,
    },
    #[error("candidate {0}: no such candidate")]
    NoSuchCandidate(CandidateId),
    #[error("{0:?} is not a question name: {QUESTION_NAME_RULE}")]
    BadQuestionName(String),
    #[error("a question needs a title that is not empty")]
    EmptyQuestionTitle,
    #[error("a question named {0} already exists: `tracker question show {0}` shows it")]
    QuestionExists(String),
    #[error(
        "no question {0}: `tracker question list` shows the questions and `tracker question add` adds one"
    )]
    NoSuchQuestion(QuestionRef),
    #[error(
        "a question offers two or more options or none: the one option {0} leaves nothing to choose"
    )]
    OneOption(String),
    #[error("the question offers option {0} twice: each option has a key of its own")]
    RepeatedOption(String),
    #[error("{0:?} is not an option key: {OPTION_KEY_RULE}")]
    BadOptionKey(String),
    #[error("option {0}: both its label and what choosing it changes are needed")]
    IncompleteOption(String),
    #[error("the default {default} is not one of the question's options: {offered}")]
    DefaultNotOffered { default: String, offered: String },
    #[error("the default {0} needs options to choose from: add them with --option")]
    DefaultWithoutOptions(String),
    #[error(
        "a question takes its default by itself only when it names one: give default with the time, or leave out the time"
    )]
    DefaultAfterWithoutDefault,
    #[error(
        "a question cannot take its default after {0:#}: give a time of at least a millisecond"
    )]
    DefaultAfterNoTime(jiff::SignedDuration),
    #[error("{0} a question needs a note saying why")]
    EmptyResolutionNote(&'static str),
    #[error("{question} {title:?} offers options: answer it with one of its keys: {offered}")]
    AnswerNeedsKey {
        question: QuestionRef,
        title: String,
        offered: String,
    },
    #[error("{question} {title:?} offers no option {key}: its keys are {offered}")]
    KeyNotOffered {
        question: QuestionRef,
        title: String,
        key: String,
        offered: String,
    },
    #[error("{question} {title:?} offers no options, so it is answered without a key, not {key}")]
    KeyWithoutOptions {
        question: QuestionRef,
        title: String,
        key: String,
    },
    #[error(
        "{question} {title:?} was already {first}; a question is answered or withdrawn once and never changed after"
    )]
    AlreadyResolved {
        question: QuestionRef,
        title: String,
        first: String,
    },
    #[error("question {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptQuestion {
        id: QuestionId,
        column: &'static str,
        value: String,
    },
    #[error("unit {id} {title:?} cannot need itself")]
    NeedsItself { id: UnitId, title: String },
    #[error(
        "unit {id} {title:?} cannot need unit {on} {on_title:?}: unit {on} already needs, waits on or filed unit {id}, directly or through other units, so neither could ever start"
    )]
    NeedCycle {
        id: UnitId,
        title: String,
        on: UnitId,
        on_title: String,
    },
    #[error(
        "unit {id} {title:?} cannot need {on}: a job is waited on mid-run by the unit that started it, with cx.wait_on"
    )]
    NeedOnJob { id: UnitId, title: String, on: On },
    #[error(
        "no probe is registered under the name {name}: {registered}; a factory registers one with Factory::probe"
    )]
    NoSuchProbe { name: String, registered: String },
    #[error("probe {probe}: column {column} holds {value:?}, which is not a valid value")]
    CorruptProbe {
        probe: String,
        column: &'static str,
        value: String,
    },
    #[error("unit {id} {title:?} cannot wait on itself")]
    WaitsOnItself { id: UnitId, title: String },
    #[error(
        "unit {id} {title:?} cannot wait on unit {on}: that would close a circle, {circle}, so none of them could ever end"
    )]
    WaitCycle {
        id: UnitId,
        title: String,
        on: UnitId,
        circle: String,
    },
    #[error(transparent)]
    ChildUnderKeyDiffers(Box<KeyMisfit>),
    #[error(
        "the child unit {parent} files under key {key:?} cannot need unit {on}: that reaches its parent ({circle}), and a parent waits on its children, so neither could ever end"
    )]
    ChildNeedsItsParent {
        parent: UnitId,
        key: String,
        on: UnitId,
        circle: String,
    },
    #[error(transparent)]
    Jobs(#[from] jobs::Error),
    #[error("unit {id} already needs {on}")]
    AlreadyNeeds { id: UnitId, on: On },
    #[error("unit {id} does not need {on}")]
    NoSuchNeed { id: UnitId, on: On },
    #[error("{0:?} is not a scheduled function's name: {SCHEDULE_NAME_RULE}")]
    BadScheduleName(String),
    #[error(
        "the scheduled function {name} is running in {holder} since {since}: it can be run again once that run ends or its interval has passed"
    )]
    ScheduleRunning {
        name: String,
        holder: String,
        since: jiff::Timestamp,
    },
    #[error(
        "scheduled function {name}: column {column} holds {value:?}, which is not a valid value"
    )]
    CorruptSchedule {
        name: String,
        column: &'static str,
        value: String,
    },
    #[error(
        "check run of step {effect}: column {column} holds {value:?}, which is not a valid value"
    )]
    CorruptCheckRun {
        effect: i64,
        column: &'static str,
        value: String,
    },
    #[error(
        "turn {id} on the branch is no longer in its queue: it was given back, or removed when its lander's lock was found free; ask for a new turn"
    )]
    TurnGone { id: crate::TurnId },
    #[error("lane wait {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptLaneWait {
        id: i64,
        column: &'static str,
        value: String,
    },
    #[error("opened session {id}: column {column} holds {value:?}, which is not a valid value")]
    CorruptOpenedSession {
        id: i64,
        column: &'static str,
        value: String,
    },
    #[error("first look {id}: looked_at holds {looked_at}, which is not a valid time")]
    CorruptFirstLook { id: i64, looked_at: i64 },
    #[error(
        "issue {issue} named in opened session {session}: first_named_at holds {at}, which is not a valid time"
    )]
    CorruptNamedIssue { session: i64, issue: i64, at: i64 },
    #[error("last look {id}: looked_at holds {looked_at}, which is not a valid time")]
    CorruptLastLook { id: i64, looked_at: i64 },
    #[error(transparent)]
    Store(store::Error),
    #[error("the state database: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

impl From<store::Error> for Error {
    fn from(error: store::Error) -> Error {
        match error {
            store::Error::Illegal(illegal) => Error::Illegal(illegal),
            store::Error::Sqlite(sqlite) => Error::Sqlite(sqlite),
            other => Error::Store(other),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "unit {parent} filed unit {child} {title:?} under key {key:?} as kind {kind} with payload {payload}, and now asks for kind {asked_kind} with payload {asked_payload}: different work wants a new key"
)]
pub struct KeyMisfit {
    pub parent: UnitId,
    pub key: String,
    pub child: UnitId,
    pub title: String,
    pub kind: String,
    pub payload: String,
    pub asked_kind: String,
    pub asked_payload: String,
}
