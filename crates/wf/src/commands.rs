use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use store::Store;
use tracker::{
    Acting, Candidate, Child, Claim, Ensured, LabelChange, Need, Needed, NewQuestion, NewUnit, On,
    Parent, Question, QuestionRef, Settled, Standing, Tracker, Transition, Unit, UnitId, Wait,
    Waiting as UnitWait,
};

use crate::cli::{
    Command, DecisionsAsked, QuestionCommand, ReportCommand, ToolsAsked, TrackerCommand,
};
use crate::logging::log_path;
use crate::output::{Output, Render};

pub const DATABASE_FILE: &str = "state.db";

#[derive(Debug, Clone, Copy, Default)]
pub struct FactoryKnows<'a> {
    pub branch: Option<&'a str>,
    pub probes: Option<&'a [String]>,
    pub drafts: Option<&'a lane::Drafts>,
    pub issue_kinds: &'a [String],
}

pub fn execute(
    command: &Command,
    state_dir: &Path,
    clock: &dyn Fn() -> Timestamp,
    memory_reserve: u64,
    factory: &FactoryKnows<'_>,
    acting: &Acting,
    out: Output,
) -> anyhow::Result<ExitCode> {
    let now = clock();
    let shown = match command {
        Command::Job(job) => {
            return crate::job::execute(job, state_dir, clock, memory_reserve, out);
        }
        Command::Checks { at } => {
            let root = crate::logging::git_toplevel().context(
                "checks reads commits from the factory's checkout, and this directory is not in a git checkout: run it from the checkout the lanes work",
            )?;
            let rev = match at {
                Some(rev) => rev.clone(),
                None => crate::checks::default_at(&root, factory.branch)?,
            };
            let mut store = open_store(state_dir, now)?;
            out.show(&crate::checks::checks_at(&mut store, &root, &rev)?)
        }
        Command::Cache(command) => {
            let mut store = open_store(state_dir, now)?;
            crate::cache_view::execute(command, &mut store, out)
        }
        Command::Machines => out.show(&Diagrams(
            machines::diagrams()
                .into_iter()
                .map(|(name, mermaid)| Diagram { name, mermaid })
                .collect(),
        )),
        Command::Log {
            name,
            unit,
            job,
            since,
            level,
            limit,
            sql,
        } => {
            let filter = logdb::Filter {
                name: name.clone(),
                unit: *unit,
                job: *job,
                since_micros: None,
                until_micros: None,
                level: *level,
                limit: *limit,
            };
            show_log(filter, *since, sql.as_deref(), state_dir, now, out)
        }
        Command::Report(ReportCommand::Tools(asked)) => out.show(&if asked.of_transcripts() {
            tools_in_transcripts(Some(state_dir), asked, now)?
        } else {
            tools_in_log(state_dir, asked, now)?
        }),
        Command::Report(ReportCommand::Decisions(asked)) => {
            show_decisions(asked, state_dir, now, out)
        }
        Command::StateDir => out.show(&StateDir {
            state_dir: state_dir.to_path_buf(),
        }),
        Command::Tracker(command) => execute_tracker(
            command,
            Call {
                state_dir,
                now,
                factory,
                acting,
                out,
            },
        ),
        Command::Submit {
            outcome,
            report,
            unit,
            attempt,
            effect,
        } => {
            let (Some(unit), Some(attempt), Some(effect)) = (unit, attempt, effect) else {
                anyhow::bail!(
                    "submit is run by a session the harness started: WF_UNIT, WF_ATTEMPT and WF_EFFECT are not all set"
                );
            };
            let submission = Submission {
                unit: UnitId(*unit),
                attempt: *attempt,
                effect: *effect,
                outcome: outcome.submitted(),
                report,
            };
            submit(submission, state_dir, now, out)
        }
    };
    shown.map(|()| ExitCode::SUCCESS)
}

fn show_log(
    filter: logdb::Filter,
    since: Option<SignedDuration>,
    sql: Option<&str>,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let state = state_dir.join(DATABASE_FILE);
    let log = log_path(state_dir);
    let reader = logdb::Reader::open(&log, state.exists().then_some(state.as_path()))
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    match sql {
        Some(sql) => out.show(&QueryRows(reader.query(sql)?)),
        None => {
            let filter = logdb::Filter {
                since_micros: since_micros(now, since)?,
                ..filter
            };
            out.show(&EventTable(
                reader
                    .events(&filter)?
                    .into_iter()
                    .map(LoggedEvent::from)
                    .collect(),
            ))
        }
    }
}

struct Submission<'a> {
    unit: UnitId,
    attempt: u32,
    effect: i64,
    outcome: lane::Submitted,
    report: &'a str,
}

fn submit(
    submission: Submission<'_>,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let Submission {
        unit,
        attempt,
        effect,
        outcome,
        report,
    } = submission;
    let mut store = open_store(state_dir, now)?;
    let waits_on = lane::submit(&mut store, unit, attempt, effect, outcome, report, now)?;
    out.show(&Submitted {
        unit,
        attempt,
        outcome: outcome.stored(),
        waits_on: waits_on.iter().map(SubmittedQuestion::of).collect(),
    })
}

fn show_decisions(
    asked: &DecisionsAsked,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let mut store = open_store(state_dir, now)?;
    let log = log_path(state_dir);
    let reader = logdb::Reader::open(&log, None)
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    out.show(&crate::report::decisions::decisions(
        &mut store, &reader, asked,
    )?)
}

pub fn tools_in_transcripts(
    state_dir: Option<&Path>,
    asked: &ToolsAsked,
    now: Timestamp,
) -> anyhow::Result<crate::report::ToolsReport> {
    let since_micros = since_micros(now, asked.since)?;
    let mut folders = asked.transcripts.clone();
    let checkout = asked
        .checkout
        .as_deref()
        .map(|checkout| {
            let projects = lane::default_projects_dir().with_context(|| {
                format!(
                    "cannot find Claude Code's projects directory, since neither {} nor HOME is set: set one, or give only --transcripts DIR in place of --checkout",
                    lane::CONFIG_DIR_VAR
                )
            })?;
            let found = crate::report::checkout::folders_of(checkout, state_dir, &projects)?;
            if asked.transcripts.is_empty() {
                found.refuse_none_read(checkout, &projects)?;
            }
            anyhow::Ok(found)
        })
        .transpose()?;
    folders.extend(
        checkout
            .iter()
            .flat_map(|found| &found.read)
            .map(|read| PathBuf::from(&read.folder)),
    );
    let sources = crate::report::load_transcripts(&folders, since_micros)?;
    Ok(crate::report::ToolsReport {
        checkout,
        ..crate::report::tools_report(&sources, asked.kind.as_deref(), asked.top)
    })
}

fn tools_in_log(
    state_dir: &Path,
    asked: &ToolsAsked,
    now: Timestamp,
) -> anyhow::Result<crate::report::ToolsReport> {
    let state = state_dir.join(DATABASE_FILE);
    let log = log_path(state_dir);
    let state_attached = state.exists();
    let reader = logdb::Reader::open(&log, state_attached.then_some(state.as_path()))
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    let since_micros = since_micros(now, asked.since)?;
    let mut sources = crate::report::load(&reader, state_attached, state_dir, since_micros)?;
    crate::report::add_owner_sessions(&mut sources, &reader, since_micros)?;
    Ok(crate::report::tools_report(
        &sources,
        asked.kind.as_deref(),
        asked.top,
    ))
}

pub fn since_micros(now: Timestamp, since: Option<SignedDuration>) -> anyhow::Result<Option<i64>> {
    since
        .map(|since| {
            now.checked_sub(since)
                .map(|from| from.as_microsecond())
                .with_context(|| format!("--since {since} reaches before any time wf can name"))
        })
        .transpose()
}

pub const PLAIN_WF_RUNS_NO_PROBES: &str = "plain wf knows no factory's probes: add a need on a probe with the factory's own command, which refuses a name it does not register";

fn refuse_unregistered_probes(on: &[On], probes: Option<&[String]>) -> anyhow::Result<()> {
    match probes {
        Some(registered) => Ok(tracker::refuse_unregistered(on, registered)?),
        None if on.iter().any(|thing| matches!(thing, On::Probe { .. })) => {
            anyhow::bail!(PLAIN_WF_RUNS_NO_PROBES)
        }
        None => Ok(()),
    }
}

#[derive(Clone, Copy)]
struct Call<'a> {
    state_dir: &'a Path,
    now: Timestamp,
    factory: &'a FactoryKnows<'a>,
    acting: &'a Acting,
    out: Output,
}

impl Call<'_> {
    fn tracker<T>(
        self,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        self.tracker_as(&Acting::default(), work)
    }

    fn acting_tracker<T>(
        self,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        self.tracker_as(self.acting, work)
    }

    fn tracker_as<T>(
        self,
        acting: &Acting,
        work: impl FnOnce(&mut Tracker<'_>) -> Result<T, tracker::Error>,
    ) -> anyhow::Result<T> {
        let mut store = open_store(self.state_dir, self.now)?;
        Ok(work(&mut Tracker::new(&mut store).acting(acting))?)
    }
}

fn execute_tracker(command: &TrackerCommand, call: Call<'_>) -> anyhow::Result<()> {
    match command {
        TrackerCommand::Add {
            title,
            body,
            kind,
            needs,
            from,
            payload,
            key,
            labels,
            priority,
        } => {
            let new = NewUnit {
                title,
                body,
                kind,
                needs,
                starts_from: None,
                payload: payload.as_ref(),
                labels,
                priority: *priority,
            };
            add(new, from.as_deref(), key.as_deref(), call)
        }
        TrackerCommand::Label { id, changes } => label(UnitId(*id), changes, call),
        TrackerCommand::Prioritize { id, priority, .. } => prioritize(UnitId(*id), *priority, call),
        TrackerCommand::List { state, labels } => list(*state, labels, call),
        TrackerCommand::Show { id } => show(UnitId(*id), call),
        TrackerCommand::Need { id, on } => need(UnitId(*id), on, call),
        TrackerCommand::Unneed { id, on } => unneed(UnitId(*id), on, call),
        TrackerCommand::Question(command) => question(command, call),
        TrackerCommand::Answer {
            question,
            key,
            note,
        } => answer(question, key.as_deref(), note, call),
        TrackerCommand::Withdraw { question, note } => withdraw(question, note, call),
        TrackerCommand::Claim { holder, ttl } => claim(holder, *ttl, call),
        TrackerCommand::Renew { id, attempt, ttl } => renew(UnitId(*id), *attempt, *ttl, call),
        TrackerCommand::Finish { id, attempt, note } => finish(UnitId(*id), *attempt, note, call),
        TrackerCommand::Release {
            id,
            attempt,
            reason,
        } => release(UnitId(*id), *attempt, reason, call),
        TrackerCommand::Escalate {
            id,
            attempt,
            reason,
        } => escalate(UnitId(*id), *attempt, reason, call),
        TrackerCommand::Requeue { id, note } => requeue(UnitId(*id), note, call),
        TrackerCommand::Note { id, text, .. } => note(UnitId(*id), text, call),
        TrackerCommand::Recall { id, note } => recall(UnitId(*id), note, call),
        TrackerCommand::Park { id, note } => park(UnitId(*id), note, call),
        TrackerCommand::Unpark { id, note } => unpark(UnitId(*id), note, call),
        TrackerCommand::Drop { id, note } => drop_unit(UnitId(*id), note, call),
    }
}

fn add(
    new: NewUnit<'_>,
    from: Option<&str>,
    key: Option<&str>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let now = call.now;
    refuse_unregistered_probes(new.needs, call.factory.probes)?;
    let start = from.map(resolve_start).transpose()?;
    let new = NewUnit {
        starts_from: start.as_ref().map(|start| start.commit.as_str()),
        ..new
    };
    let (ensured, needs) = call.tracker(|tracker| {
        let ensured = match key {
            Some(key) => tracker.ensure(key, &new, now)?,
            None => Ensured::Added(tracker.add_unit(&new, now)?),
        };
        let needs = tracker.needs(ensured.id(), now)?;
        Ok((ensured, needs))
    })?;
    match ensured {
        Ensured::Exists(unit) => call.out.show(&AlreadyOpen {
            added: false,
            unit: *unit,
        }),
        Ensured::Added(id) => {
            if let Some(start) = &start {
                pin_start(start, id)?;
            }
            call.out.show(&Added {
                added: true,
                id,
                title: new.title.to_owned(),
                kind: new.kind.to_owned(),
                needs,
                starts_from: new.starts_from.map(str::to_owned),
                key: key.map(str::to_owned),
                labels: new.labels.to_vec(),
                priority: new.priority,
            })
        }
    }
}

fn label(id: UnitId, changes: &[LabelChange], call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.label(id, changes))?;
    call.out.show(&Relabelled(unit))
}

fn prioritize(id: UnitId, priority: i64, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.prioritize(id, priority))?;
    call.out.show(&Reprioritized(unit))
}

fn list(state: Option<State>, labels: &[String], call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let (units, needs, waits, left_running) = call.tracker(|tracker| {
        Ok((
            lane::in_lane_order(
                tracker.list_labelled(state, labels)?,
                call.factory.issue_kinds,
            ),
            tracker.all_needs(now)?,
            tracker.waits(now)?,
            tracker.left_running()?,
        ))
    })?;
    call.out.show(&UnitTable(
        units
            .into_iter()
            .map(|unit| Listed {
                waits_on: waits_on(&unit, &needs),
                waiting: waits
                    .iter()
                    .find(|waiting| waiting.unit == unit.id)
                    .map(ListedWait::of),
                left_running: left_running
                    .iter()
                    .find(|left| left.unit == unit.id)
                    .cloned(),
                unit,
            })
            .collect(),
    ))
}

fn show(id: UnitId, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let shown = call.tracker(|tracker| {
        let (unit, transitions) = tracker.show(id)?;
        Ok(Shown {
            unit,
            needs: tracker.needs(id, now)?,
            waiting: tracker.wait_of(id, now)?,
            parent: tracker.parent_of(id)?,
            children: tracker.children(id)?,
            transitions,
            candidates: tracker.candidates(id)?,
        })
    })?;
    call.out.show(&shown)
}

fn need(id: UnitId, on: &On, call: Call<'_>) -> anyhow::Result<()> {
    refuse_unregistered_probes(std::slice::from_ref(on), call.factory.probes)?;
    let needs = call.tracker(|tracker| tracker.need(id, on, call.now))?;
    call.out.show(&NeedsOf { unit: id, needs })
}

fn unneed(id: UnitId, on: &On, call: Call<'_>) -> anyhow::Result<()> {
    let needs = call.tracker(|tracker| tracker.unneed(id, on, call.now))?;
    call.out.show(&NeedsOf { unit: id, needs })
}

fn question(command: &QuestionCommand, call: Call<'_>) -> anyhow::Result<()> {
    match command {
        QuestionCommand::Add {
            title,
            name,
            detail,
            options,
            default,
            blocks,
        } => {
            let blocks: Vec<UnitId> = blocks.iter().copied().map(UnitId).collect();
            let new = NewQuestion {
                title,
                detail,
                name: name.as_deref(),
                options,
                default: default.as_deref(),
                asked_by: None,
                blocks: &blocks,
            };
            let question = call.tracker(|tracker| tracker.add_question(&new, call.now))?;
            call.out.show(&QuestionAdded { question, blocks })
        }
        QuestionCommand::List => {
            let questions = call.tracker(|tracker| tracker.questions())?;
            call.out.show(&QuestionTable(questions))
        }
        QuestionCommand::Show { question } => {
            let (question, units) = call.tracker(|tracker| tracker.question(question))?;
            call.out.show(&QuestionShown { question, units })
        }
    }
}

fn answer(
    question: &QuestionRef,
    key: Option<&str>,
    note: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let settled = call.acting_tracker(|tracker| tracker.answer(question, key, note, call.now))?;
    call.out.show(&Resolved(settled))
}

fn withdraw(question: &QuestionRef, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let settled = call.acting_tracker(|tracker| tracker.withdraw(question, note, call.now))?;
    call.out.show(&Resolved(settled))
}

fn claim(holder: &str, ttl: SignedDuration, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    lane::expire_claims_of_gone_holders(
        &mut store,
        call.state_dir,
        tracker::DEFAULT_MAX_ATTEMPTS,
        now,
    )?;
    match Tracker::new(&mut store).claim(holder, ttl, now)? {
        Ok(claim) => call.out.show(&Claimed(claim)),
        Err(wait) => call.out.show(&Waiting { wait }),
    }
}

fn renew(id: UnitId, attempt: u32, ttl: SignedDuration, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.renew(id, attempt, ttl, call.now))?;
    call.out.show(&Moved(unit))
}

fn finish(id: UnitId, attempt: u32, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.finish(id, attempt, note, call.now))?;
    call.out.show(&Moved(unit))
}

fn release(id: UnitId, attempt: u32, reason: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.release(id, attempt, reason, call.now))?;
    call.out.show(&Moved(unit))
}

fn escalate(id: UnitId, attempt: u32, reason: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.tracker(|tracker| tracker.escalate(id, attempt, reason, call.now))?;
    call.out.show(&Moved(unit))
}

fn requeue(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.requeue(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

fn note(id: UnitId, text: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.note(id, text, call.now))?;
    call.out.show(&Moved(unit))
}

fn recall(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.recall(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

fn park(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let left = call.acting_tracker(|tracker| {
        let unit = tracker.park(id, note, call.now)?;
        LeftOpen::of(tracker, unit)
    })?;
    call.out.show(&left)
}

fn unpark(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unit = call.acting_tracker(|tracker| tracker.unpark(id, note, call.now))?;
    call.out.show(&Moved(unit))
}

fn drop_unit(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    let mut left = {
        let mut tracker = Tracker::new(&mut store).acting(call.acting);
        let unit = tracker.drop_unit(id, note, now)?;
        LeftOpen::of(&tracker, unit)?
    };
    left.draft = draft_after_drop(&store, call.factory.drafts, id, note, now)?;
    call.out.show(&left)
}

struct Start {
    checkout: PathBuf,
    commit: String,
}

fn resolve_start(rev: &str) -> anyhow::Result<Start> {
    let checkout = crate::logging::git_toplevel().context(
        "--from names a commit in the factory's checkout, and this directory is not in a git checkout: run tracker add from the checkout the lanes work",
    )?;
    let resolved = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .current_dir(&checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", checkout.display()))?;
    let commit = String::from_utf8_lossy(&resolved.stdout).trim().to_owned();
    if !resolved.status.success() || commit.is_empty() {
        anyhow::bail!(
            "--from {rev:?} does not resolve to a commit in {}: name a branch, tag or commit id that git rev-parse finds there",
            checkout.display()
        );
    }
    Ok(Start { checkout, commit })
}

fn pin_start(start: &Start, id: UnitId) -> anyhow::Result<()> {
    let name = lane::start_ref(id);
    let pinned = std::process::Command::new("git")
        .args(["update-ref", &name, &start.commit])
        .current_dir(&start.checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", start.checkout.display()))?;
    if !pinned.status.success() {
        anyhow::bail!(
            "unit {id} was added to start from {}, but writing {name} to keep that commit failed: {}",
            start.commit,
            String::from_utf8_lossy(&pinned.stderr).trim()
        );
    }
    Ok(())
}

pub fn open_store(state_dir: &Path, now: Timestamp) -> anyhow::Result<Store> {
    open_store_with(state_dir, now, Store::open)
}

pub fn open_store_to_move_the_run(
    state_dir: &Path,
    now: Timestamp,
    mut while_nobody_writes: impl FnMut(&store::Standing<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<Store> {
    open_store_with(state_dir, now, |path, id_if_new| {
        Store::open_to_move_the_run(path, id_if_new, &mut |standing| {
            Ok(while_nobody_writes(standing)?)
        })
    })
}

fn open_store_with(
    state_dir: &Path,
    now: Timestamp,
    open: impl FnOnce(&Path, uuid::Uuid) -> Result<Store, store::Error>,
) -> anyhow::Result<Store> {
    let path = state_dir.join(DATABASE_FILE);
    let store = match open(&path, crate::uuid_v7(now)) {
        Err(error @ (store::Error::SchemaTooNew { .. } | store::Error::BeforeTheMove(_))) => {
            return Err(error.into());
        }
        opened => opened.with_context(|| format!("cannot open the state at {}", path.display()))?,
    };
    if let Ok(build) = os::Build::running() {
        store.tell_build(&build)?;
    }
    Ok(store)
}

#[derive(Debug, Serialize)]
pub(crate) struct Submitted {
    pub(crate) unit: UnitId,
    pub(crate) attempt: u32,
    pub(crate) outcome: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) waits_on: Vec<SubmittedQuestion>,
}

#[derive(Debug, Serialize)]
pub(crate) struct SubmittedQuestion {
    pub(crate) question: String,
    pub(crate) title: String,
}

impl SubmittedQuestion {
    pub(crate) fn of(question: &tracker::Question) -> SubmittedQuestion {
        SubmittedQuestion {
            question: question.reference().to_string(),
            title: question.title.clone(),
        }
    }
}

impl Render for Submitted {
    fn human(&self) -> String {
        let mut text = format!(
            "recorded {} for unit {} at attempt {}",
            self.outcome, self.unit, self.attempt
        );
        if !self.waits_on.is_empty() {
            let asked: Vec<String> = self
                .waits_on
                .iter()
                .map(|asked| format!("{} {:?}", asked.question, asked.title))
                .collect();
            text.push_str(&format!(", asking the owner {}", asked.join(", ")));
        }
        text.push_str(": the session is over, so stop now");
        text
    }
}

#[derive(Debug, Serialize)]
struct StateDir {
    state_dir: PathBuf,
}

impl Render for StateDir {
    fn human(&self) -> String {
        self.state_dir.display().to_string()
    }
}

#[derive(Debug, Serialize)]
struct Diagram {
    name: &'static str,
    mermaid: String,
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Diagrams(Vec<Diagram>);

impl Render for Diagrams {
    fn human(&self) -> String {
        self.0
            .iter()
            .map(|diagram| format!("%% {}\n{}", diagram.name, diagram.mermaid))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Serialize)]
struct Added {
    added: bool,
    id: UnitId,
    title: String,
    kind: String,
    needs: Vec<Need>,
    starts_from: Option<String>,
    key: Option<String>,
    labels: Vec<String>,
    priority: i64,
}

impl Render for Added {
    fn human(&self) -> String {
        let mut lines = vec![format!("added unit {}: {}", self.id, self.title)];
        lines.extend(self.key.iter().map(|key| format!("key: {key}")));
        if !self.labels.is_empty() {
            lines.push(format!("labels: {}", self.labels.join(" ")));
        }
        if self.priority != 0 {
            lines.push(format!("priority: {}", self.priority));
        }
        lines.extend(
            self.starts_from
                .iter()
                .map(|commit| format!("starts from {commit}")),
        );
        lines.extend(self.needs.iter().map(need_line));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct AlreadyOpen {
    added: bool,
    unit: Unit,
}

impl Render for AlreadyOpen {
    fn human(&self) -> String {
        format!(
            "not added: unit {} {:?} has key {} and is still open\n{}",
            self.unit.id,
            self.unit.title,
            self.unit.key.as_deref().unwrap_or_default(),
            describe(&self.unit)
        )
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Relabelled(Unit);

impl Render for Relabelled {
    fn human(&self) -> String {
        format!("unit {} labels: {}", self.0.id, labels_cell(&self.0))
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Reprioritized(Unit);

impl Render for Reprioritized {
    fn human(&self) -> String {
        format!("unit {} priority: {}", self.0.id, self.0.priority)
    }
}

fn labels_cell(unit: &Unit) -> String {
    if unit.labels.is_empty() {
        String::from("-")
    } else {
        unit.labels.join(" ")
    }
}

fn need_line(need: &Need) -> String {
    if need.met {
        format!("needed {}, met", need.on)
    } else {
        format!("waits on {}", need.on)
    }
}

fn wait_lines(waiting: &UnitWait) -> Vec<String> {
    let mut lines = vec![format!(
        "waits since {} (attempt {}, step {}) on:",
        waiting.since, waiting.attempt, waiting.effect
    )];
    lines.extend(waiting.things.iter().map(|thing| format!("  {thing}")));
    if waiting.wake_on_stalled {
        lines.push(String::from(
            "  wakes as soon as a unit it waits on is stuck or parked",
        ));
    }
    if let Some(at) = waiting.give_up_at {
        lines.push(format!("  gives up waiting at {at}"));
    }
    if waiting.over {
        lines.push(String::from("the wait is over: a lane resumes it next"));
    } else if let Some(owner) = waiting.only_the_owner_moves() {
        lines.push(format!(
            "only the owner can move it: {}",
            owner
                .iter()
                .map(|thing| thing.for_the_owner())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    lines
}

fn waits_on(unit: &Unit, needs: &[Need]) -> Vec<Needed> {
    if unit.state != State::Queued {
        return Vec::new();
    }
    needs
        .iter()
        .filter(|need| need.unit == unit.id && !need.met)
        .map(|need| need.on.clone())
        .collect()
}

#[derive(Debug, Serialize)]
struct NeedsOf {
    unit: UnitId,
    needs: Vec<Need>,
}

impl Render for NeedsOf {
    fn human(&self) -> String {
        if self.needs.is_empty() {
            return format!("unit {} needs nothing", self.unit);
        }
        self.needs
            .iter()
            .map(|need| format!("unit {}: {}", self.unit, need_line(need)))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Serialize)]
struct QuestionAdded {
    #[serde(flatten)]
    question: Question,
    blocks: Vec<UnitId>,
}

impl Render for QuestionAdded {
    fn human(&self) -> String {
        let reference = self.question.reference();
        let mut lines = vec![format!(
            "added question {reference}: {}; units name it as {reference} in --needs",
            self.question.title
        )];
        lines.extend(option_lines(&self.question));
        lines.extend(
            self.blocks
                .iter()
                .map(|unit| format!("unit {unit} waits on it")),
        );
        lines.join("\n")
    }
}

fn option_lines(question: &Question) -> Vec<String> {
    question
        .options
        .iter()
        .map(|option| {
            let default = if question.default.as_deref() == Some(option.key.as_str()) {
                " (default)"
            } else {
                ""
            };
            format!("  {option}{default}")
        })
        .collect()
}

fn resolution_cell(question: &Question) -> String {
    question.resolution.as_ref().map_or_else(
        || String::from("open"),
        |resolution| match resolution {
            tracker::Resolution::Answered {
                chosen: Some(key), ..
            } => format!("answered {key}"),
            other => other.resolved().to_string(),
        },
    )
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct QuestionTable(Vec<Question>);

impl Render for QuestionTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("QUESTION"),
            String::from("STATE"),
            String::from("WAITING"),
            String::from("TITLE"),
        ]];
        for question in &self.0 {
            rows.push([
                question.reference().to_string(),
                resolution_cell(question),
                question.waiting.to_string(),
                question.title.clone(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug, Serialize)]
struct QuestionShown {
    question: Question,
    units: Vec<Unit>,
}

impl Render for QuestionShown {
    fn human(&self) -> String {
        let question = &self.question;
        let mut lines = vec![format!(
            "question {}: {}",
            question.reference(),
            question.title
        )];
        if !question.detail.is_empty() {
            lines.push(question.detail.clone());
        }
        if let Some(asked) = question.asked_by {
            lines.push(format!(
                "asked by unit {} at attempt {}",
                asked.unit, asked.attempt
            ));
        }
        lines.extend(option_lines(question));
        lines.push(
            question
                .resolution_text()
                .unwrap_or_else(|| String::from("open")),
        );
        lines.extend(self.units.iter().map(|unit| {
            format!(
                "needed by unit {} {:?} ({})",
                unit.id, unit.title, unit.state
            )
        }));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Resolved(Settled);

impl Render for Resolved {
    fn human(&self) -> String {
        let question = &self.0.question;
        let mut lines = vec![format!(
            "{} {}: {}",
            question.reference(),
            question.title,
            question.resolution_text().unwrap_or_default()
        )];
        if self.0.released.is_empty() && self.0.stuck_askers.is_empty() {
            lines.push(String::from("released no unit"));
        }
        lines.extend(
            self.0
                .released
                .iter()
                .map(|unit| format!("released unit {} {:?}", unit.id, unit.title)),
        );
        lines.extend(self.0.stuck_askers.iter().map(|unit| {
            format!(
                "unit {} {:?} asked this and is stuck: requeue it with `tracker requeue {}`",
                unit.id, unit.title, unit.id
            )
        }));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct Listed {
    #[serde(flatten)]
    unit: Unit,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waits_on: Vec<Needed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<ListedWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_running: Option<tracker::LeftRunning>,
}

#[derive(Debug, Serialize)]
struct ListedWait {
    since: Timestamp,
    ready: bool,
    only_the_owner_moves: bool,
    left: Vec<Standing>,
}

impl ListedWait {
    fn of(waiting: &UnitWait) -> ListedWait {
        let owner = waiting.only_the_owner_moves();
        ListedWait {
            since: waiting.since,
            ready: waiting.over,
            only_the_owner_moves: owner.is_some(),
            left: waiting
                .things
                .iter()
                .filter(|thing| !thing.stands.ended())
                .cloned()
                .collect(),
        }
    }

    fn line(&self) -> String {
        let left =
            |say: fn(&Standing) -> String| self.left.iter().map(say).collect::<Vec<_>>().join("; ");
        if self.ready {
            String::from("    wait over: a lane resumes it next")
        } else if self.only_the_owner_moves {
            format!(
                "    only the owner can move it: {}",
                left(Standing::for_the_owner)
            )
        } else {
            let left = left(ToString::to_string);
            format!("    waits since {} on {left}", self.since)
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct UnitTable(Vec<Listed>);

impl Render for UnitTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("ID"),
            String::from("STATE"),
            String::from("KIND"),
            String::from("PRIORITY"),
            String::from("LABELS"),
            String::from("ATTEMPT"),
            String::from("REFUSALS"),
            String::from("HOLDER"),
            String::from("CANDIDATE"),
            String::from("TITLE"),
        ]];
        for Listed { unit, .. } in &self.0 {
            rows.push([
                unit.id.to_string(),
                unit.state.to_string(),
                unit.kind.clone(),
                unit.priority.to_string(),
                labels_cell(unit),
                unit.attempt.to_string(),
                unit.refusals.to_string(),
                unit.holder.clone().unwrap_or_else(|| String::from("-")),
                unit.candidate
                    .map_or_else(|| String::from("-"), |candidate| candidate.to_string()),
                unit.title.clone(),
            ]);
        }
        let rendered = table(&rows);
        let mut lines = rendered.lines();
        let mut shown: Vec<String> = lines.next().map(String::from).into_iter().collect();
        for (listed, line) in self.0.iter().zip(lines) {
            shown.push(line.to_owned());
            shown.extend(
                listed
                    .waits_on
                    .iter()
                    .map(|needed| format!("    waits on {needed}")),
            );
            shown.extend(listed.waiting.as_ref().map(ListedWait::line));
            shown.extend(listed.left_running.as_ref().map(tracker::LeftRunning::line));
        }
        shown.join("\n")
    }
}

pub fn table<R: AsRef<[String]>>(rows: &[R]) -> String {
    let columns = rows.iter().map(|row| row.as_ref().len()).max().unwrap_or(0);
    let mut widths = vec![0usize; columns];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row.as_ref()) {
            *width = (*width).max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .as_ref()
                .iter()
                .zip(&widths)
                .enumerate()
                .map(|(column, (cell, width))| {
                    let width = *width;
                    if column + 1 == columns {
                        cell.clone()
                    } else {
                        format!("{cell:<width$}")
                    }
                })
                .collect();
            cells.join("  ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn describe(unit: &Unit) -> String {
    let mut line = format!(
        "unit {}: {} (attempt {})",
        unit.id, unit.state, unit.attempt
    );
    if let (Some(holder), Some(until)) = (&unit.holder, unit.lease_until) {
        line.push_str(&format!(", held by {holder} until {until}"));
    }
    if let Some(candidate) = unit.candidate {
        line.push_str(&format!(", candidate {candidate}"));
    }
    if unit.refusals > 0 {
        line.push_str(&format!(", refused {} times", unit.refusals));
    }
    line
}

#[derive(Debug, Serialize)]
struct LeftOpen {
    #[serde(flatten)]
    unit: Unit,
    open_children: Vec<Child>,
    #[serde(skip_serializing_if = "Option::is_none")]
    draft: Option<DraftAfterDrop>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "draft", rename_all = "snake_case")]
enum DraftAfterDrop {
    Closed { url: String },
    LeftOpen { url: String, why: String },
}

pub const DROP_CLOSES_NO_DRAFT_HERE: &str = "this command knows no factory checkout and GitHub to close it with: close it by hand, or drop units with the factory's own command from its checkout, which closes it";

fn draft_after_drop(
    store: &Store,
    drafts: Option<&lane::Drafts>,
    unit: UnitId,
    note: &str,
    now: Timestamp,
) -> anyhow::Result<Option<DraftAfterDrop>> {
    let Some(recorded) =
        tracker::fence_of(store.sql()?, unit)?.and_then(|fence| fence.pull_request)
    else {
        return Ok(None);
    };
    let Some(drafts) = drafts else {
        return Ok(Some(DraftAfterDrop::LeftOpen {
            url: recorded.url,
            why: String::from(DROP_CLOSES_NO_DRAFT_HERE),
        }));
    };
    let why = format!("the owner dropped wf unit {unit}, which held this issue: {note}");
    Ok(match drafts.close(store, unit, &why, now) {
        Ok(Some(closed)) => Some(DraftAfterDrop::Closed { url: closed.url }),
        Ok(None) => None,
        Err(error) => Some(DraftAfterDrop::LeftOpen {
            url: recorded.url,
            why: format!(
                "closing it failed ({error}). A lane or lander retries it. You can also close it by hand to let the issue go."
            ),
        }),
    })
}

impl LeftOpen {
    fn of(tracker: &Tracker<'_>, unit: Unit) -> Result<LeftOpen, tracker::Error> {
        let open_children = tracker
            .children(unit.id)?
            .into_iter()
            .filter(Child::is_open)
            .collect();
        Ok(LeftOpen {
            unit,
            open_children,
            draft: None,
        })
    }
}

impl Render for LeftOpen {
    fn human(&self) -> String {
        let mut lines = vec![describe(&self.unit)];
        match &self.draft {
            Some(DraftAfterDrop::Closed { url }) => {
                lines.push(format!("closed its draft pull request {url}"));
            }
            Some(DraftAfterDrop::LeftOpen { url, why }) => {
                lines.push(format!(
                    "its draft pull request {url} may still be open: {why}"
                ));
            }
            None => {}
        }
        lines.push(match self.open_children.len() {
            0 => return lines.join("\n"),
            1 => String::from("1 child is still open, left as it is:"),
            n => format!("{n} children are still open, left as they are:"),
        });
        lines.extend(self.open_children.iter().map(child_line));
        lines.join("\n")
    }
}

fn child_line(child: &Child) -> String {
    format!(
        "  unit {} {:?} ({}), key {}",
        child.unit.id, child.unit.title, child.unit.state, child.key
    )
}

#[derive(Debug, Serialize)]
struct Shown {
    unit: Unit,
    needs: Vec<Need>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<UnitWait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<Parent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Child>,
    transitions: Vec<Transition>,
    candidates: Vec<Candidate>,
}

fn candidate_line(candidate: &Candidate) -> String {
    let ending = match (&candidate.landed, &candidate.refusal) {
        (Some(landed), _) => format!("landed {landed}"),
        (None, Some(refusal)) => match serde_json::from_value::<lane::Refusal>(refusal.clone()) {
            Ok(refusal) => format!("refused: {}", refusal.describe()),
            Err(_) => format!("refused: {refusal}"),
        },
        (None, None) => String::from("not landed"),
    };
    let put_backs = match candidate.put_backs {
        0 => String::new(),
        n => format!(", put back {n} times"),
    };
    format!(
        "candidate {} (attempt {}) at {} on {}: {ending}{put_backs}",
        candidate.id, candidate.attempt, candidate.commit, candidate.base
    )
}

impl Render for Shown {
    fn human(&self) -> String {
        let mut lines = vec![
            describe(&self.unit),
            format!("title: {}", self.unit.title),
            format!("kind: {}", self.unit.kind),
            format!("created: {}", self.unit.created_at),
            format!("priority: {}", self.unit.priority),
            format!("labels: {}", labels_cell(&self.unit)),
        ];
        if let Some(key) = &self.unit.key {
            lines.push(format!("key: {key}"));
        }
        if let Some(parent) = &self.parent {
            lines.push(format!(
                "filed by unit {} {:?} ({}) under key {}",
                parent.unit.id, parent.unit.title, parent.unit.state, parent.key
            ));
        }
        if !self.unit.payload.is_null() {
            lines.push(format!("payload: {}", self.unit.payload));
        }
        if let Some(commit) = &self.unit.starts_from {
            lines.push(format!("starts from: {commit}"));
        }
        lines.extend(self.needs.iter().map(need_line));
        if let Some(waiting) = &self.waiting {
            lines.extend(wait_lines(waiting));
        }
        if !self.children.is_empty() {
            lines.push(format!("children ({}):", self.children.len()));
            lines.extend(self.children.iter().map(child_line));
        }
        if !self.unit.body.is_empty() {
            lines.push(String::new());
            lines.push(self.unit.body.clone());
        }
        if !self.candidates.is_empty() {
            lines.push(String::new());
            lines.extend(self.candidates.iter().map(candidate_line));
        }
        lines.push(String::new());
        let mut rows = vec![[
            String::from("AT"),
            String::from("ATTEMPT"),
            String::from("ACTOR"),
            String::from("TRANSITION"),
            String::from("NOTE"),
        ]];
        for transition in &self.transitions {
            rows.push([
                transition.at.to_string(),
                transition.attempt.to_string(),
                transition.actor.clone(),
                format!(
                    "{} --{}--> {}",
                    transition.from, transition.event, transition.to
                ),
                transition.note.clone(),
            ]);
        }
        lines.push(table(&rows));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Claimed(Claim);

impl Render for Claimed {
    fn human(&self) -> String {
        format!(
            "claimed unit {} at attempt {}: {}\n{}",
            self.0.unit.id,
            self.0.attempt,
            self.0.unit.title,
            describe(&self.0.unit)
        )
    }
}

#[derive(Debug, Serialize)]
struct Waiting {
    wait: Wait,
}

impl Render for Waiting {
    fn human(&self) -> String {
        self.wait.to_string()
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Moved(Unit);

impl Render for Moved {
    fn human(&self) -> String {
        describe(&self.0)
    }
}

#[derive(Debug, Serialize)]
struct LoggedEvent {
    id: i64,
    at: Timestamp,
    level: String,
    name: String,
    target: String,
    span: Option<i64>,
    invocation: String,
    fields: Value,
}

impl From<logdb::EventRow> for LoggedEvent {
    fn from(row: logdb::EventRow) -> LoggedEvent {
        LoggedEvent {
            id: row.id,
            at: Timestamp::from_microsecond(row.at_micros).unwrap_or(Timestamp::UNIX_EPOCH),
            level: row.level,
            name: row.name,
            target: row.target,
            span: row.span,
            invocation: row.invocation,
            fields: row.fields,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct EventTable(Vec<LoggedEvent>);

impl Render for EventTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("TIME"),
            String::from("LEVEL"),
            String::from("NAME"),
            String::from("FIELDS"),
        ]];
        for event in &self.0 {
            rows.push([
                event.at.to_string(),
                event.level.clone(),
                event.name.clone(),
                event.fields.to_string(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug)]
struct QueryRows(logdb::Table);

impl Serialize for QueryRows {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.rows.iter().map(|row| {
            self.0
                .columns
                .iter()
                .cloned()
                .zip(row.iter().cloned())
                .collect::<Map<String, Value>>()
        }))
    }
}

impl Render for QueryRows {
    fn human(&self) -> String {
        let mut rows = vec![self.0.columns.clone()];
        for row in &self.0.rows {
            rows.push(
                row.iter()
                    .map(|value| match value {
                        Value::Null => String::new(),
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    })
                    .collect(),
            );
        }
        table(&rows)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_store_wf_opens_is_told_the_running_build_so_rows_of_another_build_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::open_store(dir.path(), crate::now()).unwrap();
        assert_eq!(
            store::told_build(store.sql().unwrap()).unwrap().as_deref(),
            Some(os::Build::running().unwrap().hex())
        );
    }
}
