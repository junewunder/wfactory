use std::collections::BTreeSet;
use std::fmt::{self, Display};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use lane::{
    ByKey, Clock, DEFAULT_CHECK_WAIT, Gh, Handing, Handover, LaneKind, MAX_CHECK_WAIT, Pause, Plan,
    PlanWithLevel, Prompted, Repo, SessionScope, Settings, Stopwatch, Submitted, Submitter,
    TAKE_TOOL, Took,
};
use machines::unit::State;
use serde::Deserialize;
use serde_json::{Value, json};
use store::Store;
use tracker::{
    Brought, Claim, FiledAs, HeldByLevel, NotTaken, Probe, Probes, Tracker, Unit, UnitId, Wait,
};

use crate::mcp::{Beside, HarnessTool, Place, Served, Server};
use crate::tool_answer::Answer;
use crate::wish::{TAKES_A_WISH, WishArgs, Wishes, wish_schema};

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: TAKE_TOOL,
    says: "Take one of the factory's units for this session, by its id or its key: the factory claims it for this session, runs its program here, and answers with what the program asks of you.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.takes_units,
    waits: true,
    beside: Beside::CallsThatWait,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| {
        server
            .taking()
            .map(|taking| take_tool(taking.wishes.is_some()))
    },
    call: |server, arguments| server.take(arguments),
};

pub const NO_SESSION_ID: &str = "take needs to know which session this is, to hold the unit for it and find it again after a restart, and neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set in this server's environment, nor did this call name its thread, as those of Codex do: start the server from T3 Code, Claude Code or Codex";
pub const TAKE_A_UNIT_FIRST: &str =
    "is for a session that holds a unit: call take with a unit's id or key first";
pub const HANDED_BACK_BY_THE_OWNERS_SESSION: &str =
    "the session someone opened handed it back, which says nothing about the work";
pub const NOT_OFFERED_TO_THE_OWNER: &str = "is not offered to a session someone opened: ask the operator in the thread, and to walk away from the unit, submit hands_back";
pub const WAITS_REFUSED: &str =
    "waits is refused, so nothing was submitted and the unit is still this session's";
pub const WAITS_NEEDS_THE_LOCK: &str = "waits is refused: only the server that holds this session's lock can let its unit wait on a job, and this one does not hold it";

pub(crate) const NO_LOCAL_LANDER: &str = "This unit cannot land here through wf's lander. The lander needs Linux with a systemd user session.";

const AN_ANSWER_IS_FRESH_FOR: SignedDuration = SignedDuration::from_secs(5);

const LOOKS_WHETHER_IT_WAS_TOLD_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub struct Taking {
    pub holder: Option<String>,
    pub lease: SignedDuration,
    pub max_attempts: u32,
    pub handover: Arc<Handover>,
    pub program: Option<Sender<Claim>>,
    pub no_program: Option<String>,
    pub programs_with_lander: BTreeSet<String>,
    pub kinds: Vec<LaneKind>,
    pub repo: Repo,
    pub git_limit: Duration,
    pub gh: Gh,
    pub held_while_paused: Option<LanesPlan>,
    pub probes: Vec<Probe>,
    pub wishes: Option<Wishes>,
}

#[derive(Clone)]
pub struct LanesPlan {
    pub plan: Plan,
    pub settings: Settings,
}

impl Taking {
    pub(crate) fn hold(
        &self,
        store: &mut Store,
        state_dir: &Path,
        now: Timestamp,
    ) -> Result<Option<Claim>, String> {
        let Some(holder) = &self.holder else {
            return Ok(None);
        };
        lane::expire_claims_of_gone_holders(store, state_dir, self.max_attempts, now)
            .map_err(|error| error.to_string())?;
        let held = Tracker::new(store)
            .held_by(holder)
            .map_err(|error| error.to_string())?;
        let Some(claim) = held.into_iter().next() else {
            return Ok(None);
        };
        match Tracker::new(store).renew(claim.unit.id, claim.attempt, self.lease, now) {
            Ok(unit) => Ok(Some(Claim {
                attempt: claim.attempt,
                unit,
            })),
            Err(tracker::Error::Stale { .. }) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
}

impl LanesPlan {
    fn pause(
        &self,
        store: &Store,
        unit: Option<&Unit>,
        now: Timestamp,
    ) -> Result<Option<Pause>, tracker::Error> {
        let plan = match unit {
            Some(unit) => self
                .plan
                .with_level_for(store, unit, self.settings.pause_below)?,
            None => PlanWithLevel {
                plan: self.plan,
                level: 0.into(),
            },
        };
        Ok(plan.pause(&self.settings, now))
    }

    fn levels_of_new_units(
        &self,
        store: &Store,
        now: Timestamp,
    ) -> Result<HeldByLevel, tracker::Error> {
        match &self.settings.usage_file {
            Some(base) => self
                .plan
                .held_by_level(store, base, self.settings.pause_below, now),
            None => Ok(HeldByLevel::default()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeArgs {
    #[serde(default)]
    unit: Option<Value>,
    #[serde(default)]
    bring_commits: bool,
    #[serde(default)]
    wish: Option<WishArgs>,
    #[serde(default)]
    wait_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnersSubmitArgs {
    outcome: String,
    report: String,
    #[serde(default)]
    wait_seconds: Option<u64>,
    #[serde(default)]
    job: Option<Value>,
}

fn job_named(value: &Value) -> Option<JobId> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
    .map(JobId)
}

enum Named {
    Id(UnitId),
    Key(String),
}

impl Named {
    fn of(value: &Value) -> Option<Named> {
        match value {
            Value::Number(number) => number.as_i64().map(|id| Named::Id(UnitId(id))),
            Value::String(text) => {
                let text = text.trim();
                match text.parse::<i64>() {
                    Ok(id) => Some(Named::Id(UnitId(id))),
                    Err(_) if !text.is_empty() => Some(Named::Key(text.to_owned())),
                    Err(_) => None,
                }
            }
            _ => None,
        }
    }

    fn names(&self, claim: &Claim) -> bool {
        match self {
            Named::Id(id) => *id == claim.unit.id,
            Named::Key(key) => claim.unit.key.as_deref() == Some(key.as_str()),
        }
    }
}

impl Display for Named {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Named::Id(id) => write!(f, "{id}"),
            Named::Key(key) => f.write_str(key),
        }
    }
}

#[derive(Debug)]
enum Untaken {
    WaitNotOver {
        says: String,
        only_an_answer_ends_it: bool,
    },
    Ended(String),
    Refused(String),
}

impl From<String> for Untaken {
    fn from(why: String) -> Untaken {
        Untaken::Refused(why)
    }
}

struct Patience {
    spent: Stopwatch,
    of: SignedDuration,
}

impl Patience {
    fn start(clock: &dyn Clock, of: SignedDuration) -> Patience {
        Patience {
            spent: Stopwatch::start(clock),
            of,
        }
    }

    fn left(&self, clock: &dyn Clock) -> SignedDuration {
        if clock.is_called_off() {
            return SignedDuration::ZERO;
        }
        self.of
            .saturating_sub(self.spent.elapsed(clock))
            .max(SignedDuration::ZERO)
    }
}

pub fn waited(seconds: Option<u64>, shape: &str) -> Result<SignedDuration, String> {
    match seconds {
        None => Ok(DEFAULT_CHECK_WAIT),
        Some(seconds) => match i64::try_from(seconds) {
            Ok(seconds) if seconds <= MAX_CHECK_WAIT.as_secs() => {
                Ok(SignedDuration::from_secs(seconds))
            }
            _ => Err(format!(
                "{shape}: wait_seconds {seconds} is past the most a call waits"
            )),
        },
    }
}

pub(crate) fn held_for_usage(named: &str, why: &str) -> String {
    format!(
        "unit {named} is not taken: this factory holds a take from a session someone opened while its lanes are paused for the plan's usage. {why}. Call take again then, or sooner if a new reading leaves room"
    )
}

fn take_tool(takes_wishes: bool) -> Value {
    let mut tool = json!({
        "name": TAKE_TOOL,
        "description": "Take one of the factory's units for this session, by its id or its key: the factory claims it for this session, runs its program here, and answers with what the program asks of you. The program then checks and lands the work as it would a lane's. With no unit, it answers where the unit this session holds stands, waiting up to wait_seconds for its program to ask something or end; that is also how to pick a unit up again after the server restarted. While the unit's program waits, such as for its pull request, take waits along for up to wait_seconds and goes on once the wait is over; it answers at once when only a person's answer to a question ends the wait. With bring_commits, the commits this session already made on its checkout's branch become the start of the unit's branch, and the checkout stays as it is.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "unit": {
                    "type": "string",
                    "description": "The unit's id, such as 12, or its key, such as an outside item's; leave it out to see where this session's unit stands"
                },
                "bring_commits": {
                    "type": "boolean",
                    "default": false,
                    "description": "Bring the commits of this checkout's branch that the remote's base lacks, merged with any earlier work of the unit. Nothing is taken when the checkout has uncommitted changes, when a commit is on the local default branch and not on the remote, or when the commits conflict with the unit's earlier work"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the program to ask something or end, or for what it waits on, before answering"
                }
            },
            "additionalProperties": false
        }
    });
    if takes_wishes {
        if let Value::String(description) = &mut tool["description"] {
            description.push_str(TAKES_A_WISH);
        }
        tool["inputSchema"]["properties"]["wish"] = wish_schema();
    }
    tool
}

pub fn owners_submit_tool() -> Value {
    json!({
        "name": lane::SUBMIT_TOOL,
        "description": "Answer what the program of the unit this session took asks: done once the work is committed, cant, hands_back, or waits on a job this session started for the unit. It waits up to wait_seconds while the program checks the work, then answers with what the program says next: another prompt, how the unit ended, or that the program is still running. Do not change the tree until it answers.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "outcome": {
                    "type": "string",
                    "enum": ["done", "cant", "hands_back", "waits"],
                    "description": "done: the work is done and committed; the head of the tree is judged. cant: it cannot be done, and the unit goes to the operator as stuck. hands_back: give the unit back to the lanes, not counted as an attempt. waits: nothing is left to do until the job named by job ends; the job runs on, the unit waits for it and this session holds no unit. The answer gives a command to run in the background: it ends with the job and says whether to take the unit again."
                },
                "report": {
                    "type": "string",
                    "description": "What you did, why it cannot be done, why you hand it back, or what you will do with the job's result"
                },
                "job": {
                    "type": "integer",
                    "description": "For waits only: the id of the job this session started for the unit"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the program's next word before answering"
                }
            },
            "required": ["outcome", "report"],
            "additionalProperties": false
        }
    })
}

pub fn tree_changes(tree: &Path) -> Result<String, String> {
    let output = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(tree)
        .output()
        .map_err(|error| format!("cannot run git status in {}: {error}", tree.display()))?;
    if !output.status.success() {
        return Err(format!(
            "git status in {}: {}",
            tree.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

impl Server<'_> {
    pub(crate) fn taking(&self) -> Option<&Taking> {
        match &self.session {
            Served::Owner(owner) => owner.taking.as_ref(),
            Served::Lane(_) => None,
        }
    }

    fn handover(&self) -> Option<Arc<Handover>> {
        self.taking().map(|taking| taking.handover.clone())
    }

    pub(crate) fn hold(&mut self) -> Result<Option<Claim>, String> {
        let now = self.clock.now();
        match &self.session {
            Served::Owner(owner) => match &owner.taking {
                Some(taking) => taking.hold(&mut self.store, &self.state_dir, now),
                None => Ok(None),
            },
            Served::Lane(_) => Ok(None),
        }
    }

    pub(crate) fn pick_up_held(&mut self) -> Result<Option<Claim>, String> {
        let Some(claim) = self.hold()? else {
            return Ok(None);
        };
        let Some(taking) = self.taking() else {
            return Ok(None);
        };
        tracing::info!(
            name: "mcp.owner_picked_up",
            unit = claim.unit.id.0,
            attempt = claim.attempt,
            "mcp.owner_picked_up"
        );
        taking
            .handover
            .set(Handing::running(claim.unit.id, claim.attempt));
        if let Some(program) = &taking.program {
            program
                .send(claim.clone())
                .map_err(|_| String::from("the thread that runs the unit's program has ended"))?;
        }
        Ok(Some(claim))
    }

    pub(crate) fn no_unit_words(&mut self) -> String {
        let Some(taking) = self.taking() else {
            return String::from(TAKE_A_UNIT_FIRST);
        };
        let last = match taking.handover.now() {
            Handing::Prompt(prompted) => Some(prompted.unit.id),
            Handing::Running { unit, .. } | Handing::Ended { unit, .. } => Some(unit),
            Handing::Nothing => None,
        };
        let shown = last.and_then(|id| Tracker::new(&mut self.store).show(id).ok());
        match shown {
            Some((unit, transitions)) => {
                let note = transitions
                    .iter()
                    .rfind(|transition| {
                        !machines::unit::leaves_the_unit_where_it_is(transition.event)
                    })
                    .map(|transition| match transition.note.as_str() {
                        "" => String::new(),
                        note => format!(" ({note})"),
                    })
                    .unwrap_or_default();
                format!(
                    "{TAKE_A_UNIT_FIRST}. This session no longer holds unit {} ({}): it moved on and is {}{note}. To work it again, call take with unit {}.",
                    unit.id, unit.title, unit.state, unit.id
                )
            }
            None => String::from(TAKE_A_UNIT_FIRST),
        }
    }

    pub(crate) fn owners_unit_scope(&mut self) -> Result<SessionScope, String> {
        let Some(claim) = self.hold()? else {
            return Err(self.no_unit_words());
        };
        let Some(taking) = self.taking() else {
            return Err(self.no_unit_words());
        };
        match taking.handover.now() {
            Handing::Prompt(prompted)
                if prompted.unit.id == claim.unit.id && prompted.attempt == claim.attempt =>
            {
                Ok(scope_of(*prompted))
            }
            _ => Err(format!(
                "unit {} has no prompt waiting for this session: its program is running. Call take with no unit to see where it stands.",
                claim.unit.id
            )),
        }
    }

    pub(crate) fn take(&mut self, arguments: Value) -> Answer {
        let takes_wishes = self.taking().is_some_and(|taking| taking.wishes.is_some());
        let shape = format!(
            "take takes unit, a unit's id or key, left out to see where this session's unit stands, {}bring_commits, true to bring the commits of this checkout's branch, and wait_seconds, from 0 to {}",
            if takes_wishes {
                "or in its place wish, with title, why, words and perhaps none_of, "
            } else {
                ""
            },
            MAX_CHECK_WAIT.as_secs()
        );
        let args: TakeArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let wait = match waited(args.wait_seconds, &shape) {
            Ok(wait) => wait,
            Err(text) => return Answer::refused(text),
        };
        if args.wish.is_some() && (!takes_wishes || args.unit.is_some()) {
            return Answer::refused(format!(
                "{shape}: {}",
                if takes_wishes {
                    "give unit or wish, not both"
                } else {
                    "unknown field `wish`"
                }
            ));
        }
        let named = match &args.unit {
            None => None,
            Some(value) => match Named::of(value) {
                Some(named) => Some(named),
                None => return Answer::refused(format!("{shape}: {value} names no unit")),
            },
        };
        let Some(taking) = self.taking() else {
            return Answer::refused(format!("take {TAKE_A_UNIT_FIRST}"));
        };
        if let Some(why) = &taking.no_program {
            return Answer::refused(format!("this session's server cannot take a unit: {why}"));
        }
        if taking.holder.is_none() {
            return Answer::refused(String::from(NO_SESSION_ID));
        }
        let held = match self.hold() {
            Ok(held) => held,
            Err(text) => return Answer::refused(text),
        };
        let patience = Patience::start(self.clock, wait);
        if let Some(wish) = &args.wish {
            return self.take_a_wish(wish, held, &patience, args.bring_commits);
        }
        match (held, named) {
            (Some(claim), Some(named)) if !named.names(&claim) => {
                Answer::refused(holds_another(&claim))
            }
            (Some(claim), _) if args.bring_commits && !self.brought_commits_to(&claim) => {
                Answer::refused(brings_only_as_taken(&claim))
            }
            (Some(claim), _) => self.follow(claim, &patience, ""),
            (None, None) if args.bring_commits => Answer::refused(format!(
                "{shape}: bring_commits needs the unit to bring them into"
            )),
            (None, None) => match self
                .handover()
                .map(|handover| self.unheard_ending(&patience, &handover))
            {
                Some(Some(how)) => Answer::ok(how),
                Some(None) | None => Answer::refused(self.no_unit_words()),
            },
            (None, Some(named)) => match self.take_first(&named, &patience, args.bring_commits) {
                Ok((claim, notice)) => match self.run_its_program(&claim, &patience) {
                    Ok(()) => self.follow(claim, &patience, &notice),
                    Err(text) => Answer::refused(text),
                },
                Err(Untaken::Ended(says)) => Answer::ok(says),
                Err(Untaken::WaitNotOver { says, .. } | Untaken::Refused(says)) => {
                    Answer::refused(says)
                }
            },
        }
    }

    fn brought_commits_to(&self, claim: &Claim) -> bool {
        self.store.sql().is_ok_and(|conn| {
            matches!(
                tracker::brought_at(conn, claim.unit.id, claim.attempt),
                Ok(Some(_))
            )
        })
    }

    fn owners_checkout(&self) -> Option<PathBuf> {
        match &self.session {
            Served::Owner(owner) => Some(owner.scope.checkout.clone()),
            Served::Lane(_) => None,
        }
    }

    fn take_first(
        &mut self,
        named: &Named,
        patience: &Patience,
        bring_commits: bool,
    ) -> Result<(Claim, String), Untaken> {
        let (Some(taking), Some(checkout)) = (self.taking(), self.owners_checkout()) else {
            return Err(String::from(TAKE_A_UNIT_FIRST).into());
        };
        if !bring_commits {
            return self.take_once_its_wait_is_over(named, patience, None);
        }
        let (repo, git_limit) = (taking.repo.clone(), taking.git_limit);
        let brought = lane::commits_to_bring(&repo, &checkout, git_limit)
            .map_err(|refused| refused.to_string())?;
        let taken = self.take_once_its_wait_is_over(named, patience, Some(&brought));
        if taken.is_err()
            && let Err(error) = lane::let_go_of_brought(&self.store, &repo, &brought, git_limit)
        {
            tracing::warn!(
                name: "mcp.brought_ref_kept",
                head = brought.head,
                error = %error,
                "mcp.brought_ref_kept"
            );
        }
        taken
    }

    fn take_a_wish(
        &mut self,
        wish: &WishArgs,
        held: Option<Claim>,
        patience: &Patience,
        bring_commits: bool,
    ) -> Answer {
        if let Some(claim) = held {
            return match self.wish_filed_before(wish) {
                Ok(Some(filed)) if claim.unit.key.as_ref() == Some(&filed.key) => {
                    if bring_commits && !self.brought_commits_to(&claim) {
                        return Answer::refused(brings_only_as_taken(&claim));
                    }
                    self.follow(claim, patience, "")
                }
                Ok(_) => Answer::refused(holds_another(&claim)),
                Err(text) => Answer::refused(text),
            };
        }
        let filed = match self.file_wish(wish) {
            Ok(filed) => filed,
            Err(text) => return Answer::refused(text),
        };
        let FiledAs { key, shown } = &filed;
        let taken = self
            .take_first(&Named::Key(key.clone()), patience, bring_commits)
            .and_then(|(claim, notice)| {
                self.run_its_program(&claim, patience)?;
                Ok((claim, notice))
            });
        match taken {
            Ok((claim, notice)) => match self.what_follows(claim, patience) {
                Ok(says) => Answer::ok(format!(
                    "The person's words are filed as {key}: {shown}.\n\n{notice}{says}"
                )),
                Err(why) => Answer::refused(why),
            },
            Err(Untaken::Ended(says)) => Answer::ok(says),
            Err(Untaken::WaitNotOver { says, .. } | Untaken::Refused(says)) => {
                Answer::refused(format!(
                    "{key} ({shown}) holds the person's words, and this session does not hold its unit: {says}. Make the same call again to take it: nothing is filed a second time"
                ))
            }
        }
    }

    fn wait_while(
        &self,
        patience: &Patience,
        handover: &Handover,
        still: impl Fn(&Handing) -> bool,
    ) -> Handing {
        let mut left = Duration::try_from(patience.left(self.clock)).unwrap_or_default();
        loop {
            let slice = left.min(LOOKS_WHETHER_IT_WAS_TOLD_EVERY);
            let now = self.lets_others_answer_during(|| handover.wait_while(&still, slice));
            left -= slice;
            if left.is_zero() || self.clock.is_called_off() || !still(&now) {
                return now;
            }
        }
    }

    fn unheard_ending(&self, patience: &Patience, handover: &Handover) -> Option<String> {
        self.wait_while(patience, handover, |handing| {
            matches!(handing, Handing::Running { .. })
        });
        handover.unheard_ending(Duration::ZERO)
    }

    fn follow(&mut self, claim: Claim, patience: &Patience, notice: &str) -> Answer {
        match self.what_follows(claim, patience) {
            Ok(says) => Answer::ok(format!("{notice}{says}")),
            Err(why) => Answer::refused(why),
        }
    }

    fn what_follows(&mut self, mut claim: Claim, patience: &Patience) -> Result<String, String> {
        loop {
            let says = self.progress(&claim, patience.left(self.clock), None);
            if patience.left(self.clock).is_zero() || !self.waits_after(&claim) {
                return Ok(says);
            }
            let named = Named::Id(claim.unit.id);
            claim = match self.take_once_its_wait_is_over(&named, patience, None) {
                Ok((claim, _)) => claim,
                Err(Untaken::WaitNotOver { says, .. } | Untaken::Ended(says)) => {
                    return Ok(format!("{says}. This session holds no unit now."));
                }
                Err(Untaken::Refused(says)) => return Err(says),
            };
            self.run_its_program(&claim, patience)?;
        }
    }

    fn waits_after(&mut self, claim: &Claim) -> bool {
        Tracker::new(&mut self.store)
            .show(claim.unit.id)
            .is_ok_and(|(unit, _)| unit.state == State::Waiting && unit.attempt == claim.attempt)
    }

    fn run_its_program(&mut self, claim: &Claim, patience: &Patience) -> Result<(), String> {
        tracing::info!(
            name: "mcp.owner_took",
            unit = claim.unit.id.0,
            attempt = claim.attempt,
            "mcp.owner_took"
        );
        let Some(taking) = self.taking() else {
            return Ok(());
        };
        self.wait_while(patience, &taking.handover, |handing| {
            matches!(handing, Handing::Running { unit, attempt, .. }
                if (*unit, *attempt) == (claim.unit.id, claim.attempt))
        });
        taking
            .handover
            .set(Handing::running(claim.unit.id, claim.attempt));
        if let Some(program) = &taking.program
            && program.send(claim.clone()).is_err()
        {
            return Err(String::from(
                "the thread that runs the unit's program has ended: restart the session's server",
            ));
        }
        Ok(())
    }

    fn take_once_its_wait_is_over(
        &mut self,
        named: &Named,
        patience: &Patience,
        brings: Option<&Brought>,
    ) -> Result<(Claim, String), Untaken> {
        let mut answer_no_older_than = AN_ANSWER_IS_FRESH_FOR;
        let mut waited = false;
        loop {
            match self.take_named(named, answer_no_older_than, brings) {
                Err(Untaken::WaitNotOver {
                    only_an_answer_ends_it: false,
                    ..
                }) if !patience.left(self.clock).is_zero() => {
                    self.clock.sleep(self.poll.min(patience.left(self.clock)));
                    answer_no_older_than = SignedDuration::MAX;
                    waited = true;
                }
                Err(Untaken::Ended(says)) if !waited => return Err(Untaken::Refused(says)),
                taken => return taken,
            }
        }
    }

    fn take_named(
        &mut self,
        named: &Named,
        answer_no_older_than: SignedDuration,
        brings: Option<&Brought>,
    ) -> Result<(Claim, String), Untaken> {
        let id = match named {
            Named::Id(id) => Some(*id),
            Named::Key(key) => {
                lane::unit_with_key(&self.store, key).map_err(|error| error.to_string())?
            }
        };
        let unit = match id {
            Some(id) => Tracker::new(&mut self.store)
                .unit_named(&id.to_string())
                .map_err(|error| error.to_string())?,
            None => None,
        };
        let Some(taking) = self.taking() else {
            return Err(String::from(TAKE_A_UNIT_FIRST).into());
        };
        let holder = taking.holder.clone().unwrap_or_default();
        let lease = taking.lease;
        let probes = taking.probes.clone();
        self.refuse_while_paused(&named.to_string(), unit.as_ref(), self.clock.now())?;
        if let Some(id) = id {
            let clock = self.clock;
            Probes::new(&mut self.store)
                .run_for_the_wait_of(id, &probes, answer_no_older_than, &|| clock.now())
                .map_err(|error| error.to_string())?;
        }
        let now = self.clock.now();
        jobs::Jobs::new(&mut self.store, self.os)
            .observe_all(now)
            .map_err(|error| error.to_string())?;
        let id = match named {
            Named::Id(id) => *id,
            Named::Key(key) => {
                match lane::unit_with_key(&self.store, key).map_err(|error| error.to_string())? {
                    Some(id) => id,
                    None => {
                        let levels = self.levels_of_new_units(now)?;
                        return Ok(self.take_outside(key, (&holder, brings), &levels, now)?);
                    }
                }
            }
        };
        let (unit, _) = Tracker::new(&mut self.store)
            .show(id)
            .map_err(|e| e.to_string())?;
        if let Some(brings) = brings
            && let (Some(taking), Some(checkout)) = (self.taking(), self.owners_checkout())
        {
            let at = (&taking.repo, self.state_dir.as_path(), taking.git_limit);
            lane::refuse_what_the_unit_cannot_take(&self.store, at, &checkout, &unit, brings)
                .map_err(|refused| refused.to_string())?;
        }
        if let Some(taking) = self.taking() {
            for kind in &taking.kinds {
                if let Some(key) = kind.issue_to_claim(&unit, &taking.repo.root)? {
                    if lane::unit_with_key(&self.store, &key).map_err(|e| e.to_string())?
                        != Some(id)
                    {
                        return Err(
                            format!("unit {id} is no longer the current unit for {key}").into()
                        );
                    }
                    return Ok(self.take_outside(
                        &key,
                        (&holder, brings),
                        &HeldByLevel::default(),
                        now,
                    )?);
                }
            }
        }
        match Tracker::new(&mut self.store)
            .bringing(brings.cloned())
            .take_unit(id, &holder, lease, now)
        {
            Ok(Ok(claim)) => Ok((claim, String::new())),
            Ok(Err(not)) => {
                let title = Tracker::new(&mut self.store)
                    .show(id)
                    .map(|(unit, _)| unit.title)
                    .unwrap_or_default();
                let says = format!("unit {id} ({title}) is not taken: {not}");
                Err(match not {
                    NotTaken::WaitNotOver {
                        only_an_answer_ends_it,
                        ..
                    } => Untaken::WaitNotOver {
                        says,
                        only_an_answer_ends_it,
                    },
                    NotTaken::PastTheWork {
                        state: State::Done | State::Dropped,
                    } => Untaken::Ended(match self.landed(id)? {
                        Some(commit) => format!("{says}, landed {commit}"),
                        None => says,
                    }),
                    _ => Untaken::Refused(says),
                })
            }
            Err(error) => Err(error.to_string().into()),
        }
    }

    pub(crate) fn refuse_while_paused(
        &self,
        asked: &str,
        unit: Option<&Unit>,
        now: Timestamp,
    ) -> Result<(), String> {
        let pause = self
            .taking()
            .and_then(|taking| taking.held_while_paused.as_ref())
            .map(|lanes| lanes.pause(&self.store, unit, now))
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        let Some(pause) = pause else {
            return Ok(());
        };
        tracing::info!(
            name: "mcp.owner_take_held",
            asked,
            until = %pause.until,
            why = pause.why,
            "mcp.owner_take_held"
        );
        Err(held_for_usage(asked, &pause.to_string()))
    }

    fn landed(&self, id: UnitId) -> Result<Option<String>, String> {
        let conn = self.store.sql().map_err(|error| error.to_string())?;
        tracker::landed_commit(conn, id).map_err(|error| error.to_string())
    }

    pub(crate) fn levels_of_new_units(&self, now: Timestamp) -> Result<HeldByLevel, String> {
        self.taking()
            .and_then(|taking| taking.held_while_paused.as_ref())
            .map(|lanes| lanes.levels_of_new_units(&self.store, now))
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|error| error.to_string())
    }

    fn take_outside(
        &mut self,
        key: &str,
        (holder, brings): (&str, Option<&Brought>),
        held_by_level: &HeldByLevel,
        now: Timestamp,
    ) -> Result<(Claim, String), String> {
        let Some(taking) = self.taking() else {
            return Err(String::from(TAKE_A_UNIT_FIRST));
        };
        let kinds = taking.kinds.clone();
        let repo = taking.repo.clone();
        let gh = taking.gh.impatient();
        let by_key = ByKey {
            key,
            holder,
            ttl: taking.lease,
            now,
            max_attempts: taking.max_attempts,
            repo: &repo,
            git_limit: taking.git_limit,
            gh: &gh,
            held_by_level,
        };
        match lane::take_by_key_with_notice(&mut self.store, &kinds, &by_key, brings) {
            Ok((Took::Claimed(claim), notice)) => Ok((*claim, notice)),
            Ok((Took::Nothing(Wait::UnderTheirLevel { why, .. }), _)) => {
                tracing::info!(
                    name: "mcp.owner_take_held",
                    asked = key,
                    until = held_by_level.until.map(|until| until.to_string()),
                    why,
                    "mcp.owner_take_held"
                );
                Err(held_for_usage(key, &why))
            }
            Ok((Took::Nothing(_), _)) => Err(format!(
                "no unit has the key {key:?}, and none of the factory's kinds of lane ({}) offers an item with that key",
                kinds
                    .iter()
                    .map(LaneKind::name)
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            Err(error) => Err(error.to_string()),
        }
    }

    pub(crate) fn progress(
        &mut self,
        claim: &Claim,
        wait: SignedDuration,
        after: Option<i64>,
    ) -> String {
        let Some(taking) = self.taking() else {
            return String::from(TAKE_A_UNIT_FIRST);
        };
        let target = (claim.unit.id, claim.attempt);
        let patience = Patience::start(self.clock, wait);
        let now = self.wait_while(&patience, &taking.handover, |handing| match handing {
            Handing::Prompt(prompted) => {
                (prompted.unit.id, prompted.attempt) != target || Some(prompted.effect) == after
            }
            Handing::Ended { unit, attempt, .. } => (*unit, *attempt) != target,
            Handing::Running {
                unit,
                attempt,
                out_of_reach: Some(out_of_reach),
            } => (*unit, *attempt) != target || !out_of_reach.is_still_out_of_reach_of(self.os),
            Handing::Running { .. } | Handing::Nothing => true,
        });
        let says = match now {
            Handing::Prompt(prompted)
                if (prompted.unit.id, prompted.attempt) == target
                    && Some(prompted.effect) != after =>
            {
                let lease = claim
                    .unit
                    .lease_until
                    .map_or_else(String::new, |until| format!(" until {until}"));
                format!(
                    "Unit {} ({}) is this session's, at attempt {}. Its claim holds{lease}, and every call to this server renews it. Its program asks:\n\n{}",
                    claim.unit.id, claim.unit.title, claim.attempt, prompted.prompt
                )
            }
            Handing::Ended {
                unit, attempt, how, ..
            } if (unit, attempt) == target => {
                taking.handover.hear_ending(unit, attempt);
                return how;
            }
            now => {
                let step = lane::step_in_flight(&self.store, claim.unit.id, claim.attempt)
                    .ok()
                    .flatten()
                    .map_or_else(String::new, |step| format!(", at its step {step}"));
                if let Handing::Running {
                    unit,
                    attempt,
                    out_of_reach: Some(out_of_reach),
                } = now
                    && (unit, attempt) == target
                    && out_of_reach.is_still_out_of_reach_of(self.os)
                {
                    return format!(
                        "the program of unit {unit} cannot go on{step}: it waits for job {}, which is neither lost nor failed: {}. Once the line is set back, call take with no unit to go on with this attempt, and do not change the tree until then.",
                        out_of_reach.job, out_of_reach.under
                    );
                }
                format!(
                    "the program of unit {} is still running{step}. Call take with no unit to keep waiting, and do not change the tree until it answers.",
                    claim.unit.id
                )
            }
        };
        if after.is_none()
            && taking.programs_with_lander.contains(&claim.unit.kind)
            && self.os.runner_name() == os::JOB_SUPERVISOR
        {
            format!("{NO_LOCAL_LANDER}\n\n{says}")
        } else {
            says
        }
    }

    pub(crate) fn owners_submit(&mut self, arguments: Value) -> Answer {
        let shape = format!(
            "submit takes outcome, one of done, cant, hands_back or waits; report, the text for that outcome; for waits only, job, the id of a job this session started for the unit; and wait_seconds, from 0 to {}",
            MAX_CHECK_WAIT.as_secs()
        );
        let args: OwnersSubmitArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => return Answer::refused(format!("{shape}: {error}")),
        };
        let wait = match waited(args.wait_seconds, &shape) {
            Ok(wait) => wait,
            Err(text) => return Answer::refused(text),
        };
        let outcome = match Submitted::from_stored(&args.outcome) {
            Some(
                outcome @ (Submitted::Done
                | Submitted::Cant
                | Submitted::HandsBack
                | Submitted::Waits),
            ) => outcome,
            Some(Submitted::Needs) => {
                return Answer::refused(format!("{} {NOT_OFFERED_TO_THE_OWNER}", args.outcome));
            }
            _ => {
                return Answer::refused(format!("{shape}: {:?} is not an outcome", args.outcome));
            }
        };
        if outcome != Submitted::Waits && args.job.is_some() {
            return Answer::refused(format!(
                "{shape}: {} takes no job, so submit it without one",
                outcome.stored()
            ));
        }
        let claim = match self.hold() {
            Ok(Some(claim)) => claim,
            Ok(None) => return Answer::refused(format!("submit {}", self.no_unit_words())),
            Err(text) => return Answer::refused(text),
        };
        if outcome == Submitted::Waits
            && let Some(why) = self.session_lock_not_held()
        {
            return Answer::refused(format!("{WAITS_NEEDS_THE_LOCK}: {why}"));
        }
        let scope = match self.owners_unit_scope() {
            Ok(scope) => scope,
            Err(text) => return Answer::refused(text),
        };
        if outcome == Submitted::Waits {
            return match self.submit_owners_waits(&scope, args.job.as_ref(), &args.report) {
                Ok(job) => {
                    self.lets_calls_that_wait_begin();
                    let answer = self.progress(&claim, wait, Some(scope.effect));
                    let wakes = self
                        .wakes_when_it_ends(&claim, scope.effect, job)
                        .map_or_else(String::new, |says| format!(" {says}"));
                    Answer::ok(format!("{answer}{wakes}"))
                }
                Err(text) => Answer::refused(text),
            };
        }
        if outcome == Submitted::Done {
            match tree_changes(&scope.workspace) {
                Ok(changes) if changes.is_empty() => {}
                Ok(changes) => {
                    return Answer::refused(format!(
                        "commit first: done judges the head of the tree in {}, and these changes are not committed:\n{changes}",
                        scope.workspace.display()
                    ));
                }
                Err(text) => return Answer::refused(text),
            }
        }
        let now = self.clock.now();
        if outcome == Submitted::HandsBack
            && let Err(error) = tracker::Runs::new(&mut self.store).do_not_count(
                scope.unit.id,
                scope.attempt,
                HANDED_BACK_BY_THE_OWNERS_SESSION,
                now,
            )
        {
            return Answer::refused(error.to_string());
        }
        if let Err(error) = lane::submit(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            outcome,
            &args.report,
            now,
        ) {
            return Answer::refused(error.to_string());
        }
        self.lets_calls_that_wait_begin();
        Answer::ok(self.progress(&claim, wait, Some(scope.effect)))
    }

    fn wakes_when_it_ends(&mut self, claim: &Claim, submitted: i64, job: JobId) -> Option<String> {
        let id = claim.unit.id;
        let asks_already = self.handover().is_some_and(
            |handover| matches!(handover.now(), Handing::Prompt(next) if next.effect != submitted),
        );
        let (unit, _) = Tracker::new(&mut self.store).show(id).ok()?;
        if asks_already || !matches!(unit.state, State::Waiting | State::Claimed) {
            return None;
        }
        let command = lane::background_wait_then_take(&self.command_for_the_background(), job, id);
        Some(format!(
            "To be woken when job {job} ends, run this command in the background, in place of any earlier one for that job: `{command}`. It says how the job ended and what to do about unit {id} as it then stands: take it again, or leave it because a lane has it. After {:#} with the job still running it exits 2: run it again.",
            lane::BACKGROUND_WAIT
        ))
    }

    fn session_lock_not_held(&self) -> Option<String> {
        let Served::Owner(owner) = &self.session else {
            return None;
        };
        match &owner.session_lock {
            Some(Ok(_)) => None,
            Some(Err(why)) => Some(why.clone()),
            None => Some(String::from(NO_SESSION_ID)),
        }
    }

    fn submit_owners_waits(
        &mut self,
        scope: &SessionScope,
        named: Option<&Value>,
        report: &str,
    ) -> Result<JobId, String> {
        if scope.ask.may_start.is_empty() {
            return Err(format!(
                "{WAITS_REFUSED}: its prompt offers no jobs, so there is none to wait on. Finish the work, then submit done"
            ));
        }
        let Some(job) = named.and_then(job_named) else {
            return Err(self.why_no_waits(scope, named));
        };
        let now = self.clock.now();
        match lane::submit_waits(
            &mut self.store,
            scope.unit.id,
            scope.attempt,
            scope.effect,
            job,
            report,
            now,
        ) {
            Ok(()) => Ok(job),
            Err(lane::Error::NotStartedBySession { .. }) => Err(self.why_no_waits(scope, named)),
            Err(error) => Err(error.to_string()),
        }
    }

    fn why_no_waits(&mut self, scope: &SessionScope, named: Option<&Value>) -> String {
        let here = format!("for unit {} at attempt {}", scope.unit.id, scope.attempt);
        if let Some(job) = named.and_then(job_named) {
            let now = self.lending_what_it_follows(|server, followed| {
                let runner = &mut server.runner();
                scope.how_a_job_of_any_prompt_stands(runner, job, &mut followed.unanswered)
            });
            let earlier = format!(
                "{WAITS_REFUSED}: job {job} was started at an earlier prompt of the unit, and waits takes one started since the last prompt"
            );
            match now {
                Ok(now) => return format!("{earlier}. Now {now}"),
                Err(lane::Error::NotStartedBySession { .. }) => {}
                Err(error) => {
                    return format!("{earlier}. How it stands could not be read: {error}");
                }
            }
        }
        let why = match named {
            Some(named) => format!("job {named} is not one this session started {here}"),
            None => String::from("it names no job: give the id of one as job"),
        };
        let started = match scope.jobs_of_every_prompt(&self.store) {
            Ok(started) => format!("The jobs this session started {here}: {started}."),
            Err(error) => format!("The jobs this session started could not be read: {error}"),
        };
        format!("{WAITS_REFUSED}: {why}. {started}")
    }
}

fn holds_another(claim: &Claim) -> String {
    format!(
        "this session holds unit {} ({}) already: submit it or hand it back before taking another",
        claim.unit.id, claim.unit.title
    )
}

fn brings_only_as_taken(claim: &Claim) -> String {
    format!(
        "this session holds unit {} ({}) already, and commits are brought only as a unit is taken: merge them in the unit's work tree instead",
        claim.unit.id, claim.unit.title
    )
}

fn scope_of(prompted: Prompted) -> SessionScope {
    SessionScope {
        submitter: Submitter::Session,
        may_ask_for_another_approach: false,
        unit: prompted.unit,
        attempt: prompted.attempt,
        effect: prompted.effect,
        session: prompted.session,
        ask: prompted.ask,
        workspace: prompted.workspace,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    use jiff::{SignedDuration, Timestamp};
    use lane::{Clock, Handing};
    use machines::unit::State;
    use store::Store;
    use tracker::{
        Acting, Claim, NewQuestion, NewSetting, On, Outside, Probe, QuestionRef, Resume, Runs,
        SetFor, SettingValue, Tracker, UnitId, WaitInput,
    };

    use super::{LanesPlan, Named};
    use crate::mcp::Served;
    use crate::mcp::for_tests::{every_job_runs, lane_session, owner_session, serving};
    use crate::tool_answer::Sent;

    fn lanes_plan(dir: &std::path::Path, left: u32, now: Timestamp) -> LanesPlan {
        let mut settings = lane::Settings::new(
            "owner",
            Vec::new(),
            os::Build::of(b"build"),
            lane::Gh::on(lane::VirtualClock::new(now)),
        );
        let usage = dir.join("usage.json");
        settings.usage_file = Some(usage.clone());
        let limits = lane::RateLimits {
            five_hour: Some(lane::Window {
                used_percent: 100 - left,
                resets_at: now + SignedDuration::from_hours(1),
                refused: false,
            }),
            seven_day: None,
        };
        lane::take_reading(lane::Plan::Claude, &usage, &limits, now, now).unwrap();
        LanesPlan {
            plan: lane::Plan::Claude,
            settings,
        }
    }

    fn set_level(store: &mut Store, set_for: SetFor<'_>, percent: u32, now: Timestamp) {
        let level = NewSetting {
            worker: None,
            value: SettingValue::PauseBelow {
                percent,
                provider: None,
            },
        };
        Runs::new(store)
            .acting(&Acting::new("overseer-1", "a made-up reason").unwrap())
            .set(set_for, &[level], now)
            .unwrap();
    }

    #[test]
    fn a_readers_take_answers_with_the_open_pull_requests_age_and_checks_without_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let os = every_job_runs();
        let mut server = serving(owner_session(true), root, &os);
        let clock = Arc::new(lane::VirtualClock::new(Timestamp::UNIX_EPOCH));
        server.clock = clock.as_ref();
        let fake = test_github::FakeGh::new(test_github::Place {
            dir: root.to_owned(),
            origin: root.join(".git"),
            clock: clock.clone(),
        });
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@localhost",
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-qm",
                "base",
            ],
            &["remote", "add", "origin", "https://github.com/o/r"],
            &["remote", "add", "mine", "https://github.com/contributor/r"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        fake.viewer_has("READ");
        let issue = fake.issue_opened("greeting", "fix it", &[]);
        let body = format!("Closes o/r#{issue}\nwords from elsewhere");
        let pr = test_github::fork_opens_from(&fake.state, "untrusted", &body, "[]");
        std::fs::write(fake.pr(pr).join("created"), clock.now().to_string()).unwrap();
        clock.advance(SignedDuration::from_mins(34));
        if let Served::Owner(owner) = &mut server.session
            && let Some(taking) = &mut owner.taking
        {
            taking.holder = Some(String::from("owner-session"));
            taking.gh = fake.gh();
            taking.repo = lane::Repo::new(root);
            taking.kinds = vec![lane::LaneKind::issues(
                "issues",
                lane::IssueQueue {
                    kind: "issue",
                    label: "ready",
                    repository: |_| Ok(String::from("o/r")),
                    prerequisites: None,
                    holds: None,
                },
            )];
        }
        let args = serde_json::json!({
            "unit": lane::issue_key("o/r", issue),
            "wait_seconds": 0
        });
        let missing = server.take(args.clone()).within_limit();
        assert!(
            missing.refused && missing.text.contains("pushes_to_fork"),
            "{}",
            missing.text
        );
        if let Served::Owner(owner) = &mut server.session
            && let Some(taking) = &mut owner.taking
        {
            taking.repo.fork = Some(String::from("mine"));
        }
        let answer = server.take(args).within_limit();
        let says = answer.text;
        assert!(
            !answer.refused
                && says.contains(&format!("pull request #{pr} "))
                && says.contains("34 minutes ago")
                && says.contains("no checks reported"),
            "{says}"
        );
        assert!(
            !says.contains("words from elsewhere") && !says.contains("untrusted"),
            "{says}"
        );
    }

    #[test]
    fn an_owners_take_is_held_by_the_level_of_the_unit_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let now = Timestamp::UNIX_EPOCH;
        let mut store = crate::commands::open_store(dir.path(), now).unwrap();
        let lanes = lanes_plan(dir.path(), 5, now);
        let mut tracker = Tracker::new(&mut store);
        let [urgent, other] = ["urgent", "other"].map(|title| {
            let id = tracker.add(title, "", "unit", now).unwrap();
            tracker.show(id).unwrap().0
        });
        set_level(&mut store, SetFor::Unit(urgent.id), 0, now);
        let held = |unit| lanes.pause(&store, Some(unit), now).unwrap().is_some();
        assert_eq!([&urgent, &other].map(held), [false, true]);
    }

    #[test]
    fn an_owners_take_of_a_key_with_no_unit_is_held_by_the_level_of_the_kind_it_would_get() {
        for (left, kinds_level, takes) in [
            (5, Some(0), true),
            (5, None, false),
            (20, Some(50), false),
            (20, None, true),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let os = every_job_runs();
            let mut server = serving(owner_session(true), dir.path(), &os);
            let now = server.clock.now();
            if let Served::Owner(owner) = &mut server.session
                && let Some(taking) = &mut owner.taking
            {
                taking.holder = Some(String::from("owner-session"));
                taking.held_while_paused = Some(lanes_plan(dir.path(), left, now));
                taking.kinds = vec![lane::LaneKind::new("listed", |take| {
                    take.claim_first([Outside::new("task-7", "a task", "issue")])
                })];
            }
            if let Some(percent) = kinds_level {
                set_level(&mut server.store, SetFor::Kind("issue"), percent, now);
            }
            let took = server.take_named(
                &Named::Key(String::from("task-7")),
                super::AN_ANSWER_IS_FRESH_FOR,
                None,
            );
            assert_eq!(
                took.is_ok(),
                takes,
                "{left}% left, {kinds_level:?}: {took:?}"
            );
            if let Err(why) = took {
                let super::Untaken::Refused(why) = why else {
                    panic!("{why:?}");
                };
                assert!(
                    why.contains("holds a take from a session someone opened while"),
                    "{why}"
                );
                assert!(why.contains("of the 5-hour window is left"), "{why}");
                assert!(
                    lane::unit_with_key(&server.store, "task-7")
                        .unwrap()
                        .is_none()
                );
            }
        }
    }

    const EVERY: SignedDuration = SignedDuration::from_mins(1);
    const UNITS_KEY: &str = "github:o/r#7";
    const SESSION: &str = "owner-session";

    fn on_probe(name: &str) -> On {
        On::Probe {
            name: name.to_owned(),
            arg: String::from("7"),
        }
    }

    fn suspends(store: &mut Store, claim: &Claim, on: On, now: Timestamp) {
        let input = serde_json::to_string(&WaitInput {
            on: vec![on],
            wake_on_stalled: false,
            give_up_after: None,
        })
        .unwrap();
        let change = store.change().unwrap();
        change
            .sql()
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, ?2, (SELECT count(*) FROM effect WHERE unit = ?1), ?3, ?4, ?5)",
                (
                    claim.unit.id.0,
                    claim.attempt,
                    tracker::WAIT_STEP,
                    input,
                    now.as_millisecond(),
                ),
            )
            .unwrap();
        change.commit().unwrap();
        Tracker::new(store)
            .suspend(claim.unit.id, claim.attempt, "waits", now)
            .unwrap();
    }

    fn met_at_look(name: &str, met_at: u32) -> (Probe, Arc<AtomicU32>) {
        let looks = Arc::new(AtomicU32::new(0));
        let counted = looks.clone();
        let probe = Probe::new(name, EVERY, move |_| {
            let look = counted.fetch_add(1, Ordering::SeqCst) + 1;
            Ok((look >= met_at).then(|| String::from("merged")))
        });
        (probe, looks)
    }

    enum Then {
        Asks,
        WaitsOn(On),
        Lands,
    }

    struct Waits {
        dir: tempfile::TempDir,
        clock: Arc<lane::VirtualClock>,
        os: test_services::Scripted,
        unit: UnitId,
    }

    impl Waits {
        fn on(on: On) -> Waits {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(lane::VirtualClock::new(Timestamp::UNIX_EPOCH));
            let now = clock.now();
            let mut store = crate::commands::open_store(dir.path(), now).unwrap();
            let claim = Tracker::new(&mut store)
                .claim_outside(
                    "lane-1",
                    EVERY,
                    now,
                    &[Outside::new(UNITS_KEY, "say hello", "issue")],
                )
                .unwrap()
                .unwrap();
            suspends(&mut store, &claim, on, now);
            Waits {
                dir,
                clock,
                os: every_job_runs(),
                unit: claim.unit.id,
            }
        }

        fn store(&self) -> Store {
            crate::commands::open_store(self.dir.path(), self.clock.now()).unwrap()
        }

        fn takes(&self, probes: Vec<Probe>, wait_seconds: u64, program: Vec<Then>) -> Sent {
            let mut server = serving(owner_session(true), self.dir.path(), &self.os);
            server.clock = &self.clock;
            let (send, claims) = std::sync::mpsc::channel::<Claim>();
            let handover = Arc::new(lane::Handover::new());
            if let Served::Owner(owner) = &mut server.session
                && let Some(taking) = &mut owner.taking
            {
                taking.holder = Some(String::from(SESSION));
                taking.lease = SignedDuration::from_hours(1);
                taking.probes = probes;
                taking.program = Some(send);
                taking.handover = handover.clone();
                taking.gh.program = self.dir.path().join("no-gh-is-asked");
                taking.kinds = vec![lane::LaneKind::issues(
                    "issues",
                    lane::IssueQueue {
                        kind: "issue",
                        label: "ready",
                        repository: |_| Ok(String::from("o/r")),
                        prerequisites: None,
                        holds: None,
                    },
                )];
            }
            let (mut store, clock) = (self.store(), self.clock.clone());
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    for (claim, then) in claims.iter().zip(program) {
                        handover.set(plays(&mut store, &claim, then, clock.now()));
                    }
                });
                let answer = server.take(serde_json::json!({
                    "unit": self.unit.0,
                    "wait_seconds": wait_seconds
                }));
                drop(server);
                answer.within_limit()
            })
        }

        fn waited(&self) -> SignedDuration {
            self.clock.now().duration_since(Timestamp::UNIX_EPOCH)
        }
    }

    fn plays(store: &mut Store, claim: &Claim, then: Then, now: Timestamp) -> Handing {
        let ended = |how: &str| Handing::Ended {
            unit: claim.unit.id,
            attempt: claim.attempt,
            how: how.to_owned(),
            heard: false,
        };
        match then {
            Then::Asks => {
                let Served::Lane(scope) = lane_session(lane::Submitter::Session, Vec::new()) else {
                    panic!("a lane's session");
                };
                Handing::Prompt(Box::new(lane::Prompted {
                    unit: claim.unit.clone(),
                    attempt: claim.attempt,
                    effect: 9,
                    session: scope.session,
                    prompt: String::from("Fix what the review found."),
                    ask: scope.ask,
                    workspace: scope.workspace,
                }))
            }
            Then::WaitsOn(on) => {
                suspends(store, claim, on, now);
                ended("it waits")
            }
            Then::Lands => {
                Tracker::new(store)
                    .finish(claim.unit.id, claim.attempt, "landed", now)
                    .unwrap();
                ended("unit 1 at attempt 1: landed")
            }
        }
    }

    #[test]
    fn one_take_waits_along_holding_nothing_and_answers_with_the_prompt_soon_after_the_change() {
        let waits = Waits::on(on_probe("merges"));
        let (probe, looks) = met_at_look("merges", 4);
        let (dir, unit) = (waits.dir.path().to_path_buf(), waits.unit);
        waits.clock.on_sleep(move |now| {
            let mut store = crate::commands::open_store(&dir, now).unwrap();
            let (unit, _) = Tracker::new(&mut store).show(unit).unwrap();
            assert_eq!((unit.state, unit.holder), (State::Waiting, None));
        });
        let sent = waits.takes(vec![probe], 900, vec![Then::Asks]);
        assert!(!sent.refused, "{sent:?}");
        assert!(sent.text.contains("Fix what the review found."), "{sent:?}");
        assert_eq!(looks.load(Ordering::SeqCst), 4);
        assert!(
            waits.waited() <= EVERY * 4,
            "it changed after three looks, and the call took {:#}",
            waits.waited()
        );
    }

    #[test]
    fn a_program_that_waits_again_is_followed_to_its_landing_in_the_same_call() {
        let waits = Waits::on(on_probe("checks"));
        let (checks, _) = met_at_look("checks", 2);
        let (merges, _) = met_at_look("merges", 3);
        let program = vec![Then::WaitsOn(on_probe("merges")), Then::Lands];
        let sent = waits.takes(vec![checks, merges], 900, program);
        assert!(!sent.refused && sent.text.contains("landed"), "{sent:?}");
        assert!(waits.waited() <= EVERY * 4, "{:#}", waits.waited());
    }

    #[test]
    fn a_take_whose_time_runs_out_says_what_the_unit_waits_for_and_since_when() {
        for (program, first_met, refused) in [
            (Vec::new(), u32::MAX, true),
            (vec![Then::WaitsOn(on_probe("merges"))], 2, false),
        ] {
            let waits = Waits::on(on_probe("checks"));
            let (checks, _) = met_at_look("checks", first_met);
            let (merges, _) = met_at_look("merges", u32::MAX);
            let sent = waits.takes(vec![checks, merges], 600, program);
            assert_eq!(sent.refused, refused, "{sent:?}");
            assert!(
                sent.text
                    .contains("its program waits since 1970-01-01T00:0")
                    && sent.text.contains("not met when checked at 1970-01-01T00:"),
                "{sent:?}"
            );
            assert_eq!(waits.waited(), SignedDuration::from_mins(10));
        }
    }

    #[test]
    fn a_take_of_0_seconds_looks_once_unless_the_last_answer_is_fresh_and_answers_at_once() {
        let waits = Waits::on(on_probe("merges"));
        let (probe, looks) = met_at_look("merges", 3);
        for (seconds_later, looked) in [(0, 1), (4, 1), (2, 2)] {
            waits
                .clock
                .advance(SignedDuration::from_secs(seconds_later));
            let before = waits.waited();
            let sent = waits.takes(vec![probe.clone()], 0, Vec::new());
            assert!(sent.refused, "{sent:?}");
            assert!(sent.text.contains("the wait is not over"), "{sent:?}");
            assert_eq!(looks.load(Ordering::SeqCst), looked, "{sent:?}");
            assert_eq!(waits.waited(), before);
        }
        waits.clock.advance(SignedDuration::from_secs(6));
        let sent = waits.takes(vec![probe], 0, Vec::new());
        assert!(!sent.refused, "{sent:?}");
        let (unit, _) = Tracker::new(&mut waits.store()).show(waits.unit).unwrap();
        assert_eq!(unit.holder.as_deref(), Some(SESSION));
    }

    #[test]
    fn a_lane_that_takes_the_unit_ends_the_call_which_says_so_or_that_it_landed() {
        for (lands, says) in [(false, "it is claimed by lane-2"), (true, "it is done")] {
            let waits = Waits::on(on_probe("merges"));
            let (probe, _) = met_at_look("merges", u32::MAX);
            let dir = waits.dir.path().to_path_buf();
            let taken = AtomicBool::new(false);
            waits.clock.on_sleep(move |now| {
                if now < Timestamp::UNIX_EPOCH + EVERY || taken.swap(true, Ordering::SeqCst) {
                    return;
                }
                let mut store = crate::commands::open_store(&dir, now).unwrap();
                let (met, _) = met_at_look("merges", 1);
                tracker::Probes::new(&mut store)
                    .run_due(&[met], &|| now)
                    .unwrap();
                let mut tracker = Tracker::new(&mut store);
                let resumed = tracker.resume("lane-2", EVERY, now).unwrap();
                let Resume::Resumed(claim) = resumed else {
                    panic!("{resumed:?}");
                };
                if lands {
                    tracker
                        .finish(claim.unit.id, claim.attempt, "landed", now)
                        .unwrap();
                }
            });
            let sent = waits.takes(vec![probe], 900, Vec::new());
            assert_eq!(sent.refused, !lands, "{sent:?}");
            assert!(sent.text.contains(says), "{sent:?}");
            assert_eq!(waits.waited(), EVERY);
        }
    }

    #[test]
    fn a_unit_that_only_an_answer_moves_is_not_waited_for_and_the_open_question_is_named() {
        let waits = Waits::on(on_probe("merges"));
        let now = waits.clock.now();
        let question = Tracker::new(&mut waits.store())
            .add_question(
                &NewQuestion {
                    title: "Which greeting?",
                    ..NewQuestion::default()
                },
                now,
            )
            .unwrap();
        let (probe, _) = met_at_look("merges", 1);
        let on = On::Question(QuestionRef::Id(question.id));
        let sent = waits.takes(vec![probe], 900, vec![Then::WaitsOn(on)]);
        assert!(
            sent.text.contains("\"Which greeting?\" is open"),
            "{sent:?}"
        );
        let sent = waits.takes(Vec::new(), 900, Vec::new());
        assert!(
            sent.refused && sent.text.contains("\"Which greeting?\" is open"),
            "{sent:?}"
        );
        assert_eq!(waits.waited(), SignedDuration::ZERO);
    }
}
