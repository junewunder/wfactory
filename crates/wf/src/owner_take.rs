use std::fmt::{self, Display};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender;

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use lane::{
    ByKey, DEFAULT_CHECK_WAIT, Gh, Handing, Handover, LaneKind, MAX_CHECK_WAIT, Pause, Plan,
    PlanWithLevel, Prompted, Repo, SessionScope, Settings, Submitted, Submitter, TAKE_TOOL, Took,
};
use machines::unit::State;
use serde::Deserialize;
use serde_json::{Value, json};
use store::Store;
use tracker::{Claim, HeldByLevel, Tracker, Unit, UnitId, Wait};

use crate::mcp::{HarnessTool, Place, Served, Server};
use crate::tool_answer::Answer;

pub(crate) const TOOL: HarnessTool = HarnessTool {
    name: TAKE_TOOL,
    says: "Take one of the factory's units for this session, by its id or its key: the factory claims it for this session, runs its program here, and answers with what the program asks of you.",
    lanes_sessions: false,
    owners_sessions: |owners| owners.takes_units,
    place: |_| Place::BeforeTheFactorys,
    offer: |server| server.taking().map(|_| take_tool()),
    call: |server, arguments| server.take(arguments),
};

pub const NO_SESSION_ID: &str = "take needs to know which session this is, to hold the unit for it and find it again after a restart, and neither T3CODE_THREAD_ID nor CLAUDE_CODE_SESSION_ID is set in this server's environment, nor did this call name its thread, as those of Codex do: start the server from T3 Code, Claude Code or Codex";
pub const TAKE_A_UNIT_FIRST: &str =
    "is for a session that holds a unit: call take with a unit's id or key first";
pub const HANDED_BACK_BY_THE_OWNERS_SESSION: &str =
    "the owner's session handed it back, which says nothing about the work";
pub const NOT_OFFERED_TO_THE_OWNER: &str = "is not offered to an owner's session: ask the owner in the thread, and to walk away from the unit, submit hands_back";
pub const WAITS_REFUSED: &str =
    "waits is refused, so nothing was submitted and the unit is still this session's";
pub const WAITS_NEEDS_THE_LOCK: &str = "waits is refused: only the server that holds this session's lock can let its unit wait on a job, and this one does not hold it";

pub struct Taking {
    pub holder: Option<String>,
    pub lease: SignedDuration,
    pub max_attempts: u32,
    pub handover: Arc<Handover>,
    pub program: Option<Sender<Claim>>,
    pub no_program: Option<String>,
    pub kinds: Vec<LaneKind>,
    pub repo: Repo,
    pub git_limit: std::time::Duration,
    pub gh: Gh,
    pub held_while_paused: Option<LanesPlan>,
}

pub struct LanesPlan {
    pub plan: Plan,
    pub settings: Settings,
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

fn held_for_usage(named: &str, why: &str) -> String {
    format!(
        "unit {named} is not taken: this factory holds an owner's take while its lanes are paused for the plan's usage. {why}. Call take again then, or sooner if a new reading leaves room"
    )
}

fn std_duration(wait: SignedDuration) -> std::time::Duration {
    std::time::Duration::from_millis(u64::try_from(wait.as_millis()).unwrap_or(0))
}

fn take_tool() -> Value {
    json!({
        "name": TAKE_TOOL,
        "description": "Take one of the factory's units for this session, by its id or its key: the factory claims it for this session, runs its program here, and answers with what the program asks of you. The program then checks and lands the work as it would a lane's. With no unit, it answers where the unit this session holds stands, waiting up to wait_seconds for its program to ask something or end; that is also how to pick a unit up again after the server restarted.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "unit": {
                    "type": "string",
                    "description": "The unit's id, such as 12, or its key, such as an outside item's; leave it out to see where this session's unit stands"
                },
                "wait_seconds": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_CHECK_WAIT.as_secs(),
                    "default": DEFAULT_CHECK_WAIT.as_secs(),
                    "description": "How long to wait for the program to ask something or end before answering"
                }
            },
            "additionalProperties": false
        }
    })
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
                    "description": "done: the work is done and committed; the head of the tree is judged. cant: it cannot be done, and the unit goes to the owner as stuck. hands_back: give the unit back to the lanes, not counted as an attempt. waits: nothing is left to do until the job named by job ends; the job runs on, the unit waits for it and this session holds no unit. The answer gives a command to run in the background: it ends with the job and says whether to take the unit again."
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
    fn taking(&self) -> Option<&Taking> {
        match &self.session {
            Served::Owner(owner) => owner.taking.as_ref(),
            Served::Lane(_) => None,
        }
    }

    fn handover(&self) -> Option<Arc<Handover>> {
        self.taking().map(|taking| taking.handover.clone())
    }

    pub(crate) fn hold(&mut self) -> Result<Option<Claim>, String> {
        let Some(taking) = self.taking() else {
            return Ok(None);
        };
        let Some(holder) = taking.holder.clone() else {
            return Ok(None);
        };
        let (lease, max_attempts) = (taking.lease, taking.max_attempts);
        let now = self.clock.now();
        lane::expire_claims_of_gone_holders(&mut self.store, &self.state_dir, max_attempts, now)
            .map_err(|error| error.to_string())?;
        let held = Tracker::new(&mut self.store)
            .held_by(&holder)
            .map_err(|error| error.to_string())?;
        let Some(claim) = held.into_iter().next() else {
            return Ok(None);
        };
        match Tracker::new(&mut self.store).renew(claim.unit.id, claim.attempt, lease, now) {
            Ok(unit) => Ok(Some(Claim {
                attempt: claim.attempt,
                unit,
            })),
            Err(tracker::Error::Stale { .. }) => Ok(None),
            Err(error) => Err(error.to_string()),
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
        let shape = format!(
            "take takes unit, a unit's id or key, left out to see where this session's unit stands, and wait_seconds, from 0 to {}",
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
        match (held, named) {
            (Some(claim), Some(named)) if !named.names(&claim) => Answer::refused(format!(
                "this session holds unit {} ({}) already: submit it or hand it back before taking another",
                claim.unit.id, claim.unit.title
            )),
            (Some(claim), _) => Answer::ok(self.progress(&claim, wait, None)),
            (None, None) => match self
                .handover()
                .map(|handover| handover.unheard_ending(std_duration(wait)))
            {
                Some(Some(how)) => Answer::ok(how),
                Some(None) | None => Answer::refused(self.no_unit_words()),
            },
            (None, Some(named)) => match self.take_named(&named) {
                Ok(claim) => {
                    tracing::info!(
                        name: "mcp.owner_took",
                        unit = claim.unit.id.0,
                        attempt = claim.attempt,
                        "mcp.owner_took"
                    );
                    if let Some(taking) = self.taking() {
                        taking.handover.wait_while(
                            |handing| {
                                matches!(handing, Handing::Running { unit, attempt, .. }
                                    if (*unit, *attempt) == (claim.unit.id, claim.attempt))
                            },
                            std_duration(wait),
                        );
                        taking
                            .handover
                            .set(Handing::running(claim.unit.id, claim.attempt));
                        if let Some(program) = &taking.program
                            && program.send(claim.clone()).is_err()
                        {
                            return Answer::refused(String::from(
                                "the thread that runs the unit's program has ended: restart the session's server",
                            ));
                        }
                    }
                    Answer::ok(self.progress(&claim, wait, None))
                }
                Err(text) => Answer::refused(text),
            },
        }
    }

    fn take_named(&mut self, named: &Named) -> Result<Claim, String> {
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
            return Err(String::from(TAKE_A_UNIT_FIRST));
        };
        let holder = taking.holder.clone().unwrap_or_default();
        let lease = taking.lease;
        let now = self.clock.now();
        let pause = taking
            .held_while_paused
            .as_ref()
            .map(|lanes| lanes.pause(&self.store, unit.as_ref(), now))
            .transpose()
            .map_err(|error| error.to_string())?
            .flatten();
        if let Some(pause) = pause {
            tracing::info!(
                name: "mcp.owner_take_held",
                asked = %named,
                until = %pause.until,
                why = pause.why,
                "mcp.owner_take_held"
            );
            return Err(held_for_usage(&named.to_string(), &pause.to_string()));
        }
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
                        return self.take_outside(key, &holder, &levels, now);
                    }
                }
            }
        };
        let (unit, _) = Tracker::new(&mut self.store)
            .show(id)
            .map_err(|e| e.to_string())?;
        if let Some(taking) = self.taking() {
            for kind in &taking.kinds {
                if let Some(key) = kind.issue_to_claim(&unit, &taking.repo.root, &taking.gh)? {
                    if lane::unit_with_key(&self.store, &key).map_err(|e| e.to_string())?
                        != Some(id)
                    {
                        return Err(format!("unit {id} is no longer the current unit for {key}"));
                    }
                    return self.take_outside(&key, &holder, &HeldByLevel::default(), now);
                }
            }
        }
        match Tracker::new(&mut self.store).take_unit(id, &holder, lease, now) {
            Ok(Ok(claim)) => Ok(claim),
            Ok(Err(not)) => {
                let title = Tracker::new(&mut self.store)
                    .show(id)
                    .map(|(unit, _)| unit.title)
                    .unwrap_or_default();
                Err(format!("unit {id} ({title}) is not taken: {not}"))
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn levels_of_new_units(&self, now: Timestamp) -> Result<HeldByLevel, String> {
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
        holder: &str,
        held_by_level: &HeldByLevel,
        now: Timestamp,
    ) -> Result<Claim, String> {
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
        match lane::take_by_key(&mut self.store, &kinds, &by_key) {
            Ok(Took::Claimed(claim)) => Ok(*claim),
            Ok(Took::Nothing(Wait::UnderTheirLevel { why, .. })) => {
                tracing::info!(
                    name: "mcp.owner_take_held",
                    asked = key,
                    until = held_by_level.until.map(|until| until.to_string()),
                    why,
                    "mcp.owner_take_held"
                );
                Err(held_for_usage(key, &why))
            }
            Ok(Took::Nothing(_)) => Err(format!(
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
        let now = taking.handover.wait_while(
            |handing| match handing {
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
            },
            std_duration(wait),
        );
        match now {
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
                how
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
    use jiff::{SignedDuration, Timestamp};
    use store::Store;
    use tracker::{Acting, NewSetting, Outside, Runs, SetFor, SettingValue, Tracker};

    use super::{LanesPlan, Named};
    use crate::mcp::Served;
    use crate::mcp::for_tests::{every_job_runs, owner_session, serving};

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
            let took = server.take_named(&Named::Key(String::from("task-7")));
            assert_eq!(
                took.is_ok(),
                takes,
                "{left}% left, {kinds_level:?}: {took:?}"
            );
            if let Err(why) = took {
                assert!(why.contains("holds an owner's take while"), "{why}");
                assert!(why.contains("of the 5-hour window is left"), "{why}");
                assert!(
                    lane::unit_with_key(&server.store, "task-7")
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
}
