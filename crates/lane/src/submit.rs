use jiff::Timestamp;
use jobs::JobId;
use rusqlite::{Connection, OptionalExtension, params};
use store::Store;
use tracker::{Question, QuestionRef, UnitId};

use crate::Error;
use crate::ask_owner::{OwnerQuestion, ask_in, log_asked, open_step};
use crate::findings::{Finding, as_one_list};
use crate::session_jobs::{job_list, started_by_session};
use crate::wanted_calls::{HeldDone, asked_before_done};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitted {
    Done,
    Cant,
    Needs,
    HandsBack,
    Waits,
    Pass,
    Fix,
    AnotherApproach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActedOn {
    GraceStop,
    Result,
}

impl ActedOn {
    pub const ALL: [ActedOn; 2] = [ActedOn::GraceStop, ActedOn::Result];

    pub fn stored(self) -> &'static str {
        match self {
            ActedOn::GraceStop => "grace_stop",
            ActedOn::Result => "result",
        }
    }

    pub fn from_stored(text: &str) -> Option<ActedOn> {
        ActedOn::ALL
            .into_iter()
            .find(|acted| acted.stored() == text)
    }

    pub fn in_words(self) -> &'static str {
        match self {
            ActedOn::GraceStop => {
                "stopped the session and its jobs when it kept running past the submit grace"
            }
            ActedOn::Result => "took it as the step's result",
        }
    }
}

pub(crate) struct ActedOnRow {
    pub outcome: String,
    pub report: String,
    pub job: Option<i64>,
    pub findings: Option<String>,
}

pub(crate) fn act_on_submission(
    sql: &rusqlite::Connection,
    (unit, attempt, effect): (UnitId, u32, i64),
    acted: ActedOn,
) -> Result<Option<ActedOnRow>, rusqlite::Error> {
    let row: Option<(ActedOnRow, String)> = sql
        .query_row(
            "UPDATE submission SET acted_on = coalesce(acted_on, ?2) WHERE effect = ?1 RETURNING outcome, report, job, findings, acted_on",
            params![effect, acted.stored()],
            |row| {
                Ok((
                    ActedOnRow {
                        outcome: row.get(0)?,
                        report: row.get(1)?,
                        job: row.get(2)?,
                        findings: row.get(3)?,
                    },
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(row, first_acted)| {
        tracing::info!(
            name: "submission.acted_on",
            unit = unit.0,
            attempt,
            effect,
            outcome = row.outcome,
            acted = first_acted,
            "submission.acted_on"
        );
        row
    }))
}

fn refuse_once_acted_on(
    sql: &rusqlite::Connection,
    (unit, attempt, effect): (UnitId, u32, i64),
) -> Result<(), Error> {
    let found: Option<(String, Option<String>)> = sql
        .query_row(
            "SELECT submission.outcome, submission.acted_on FROM submission JOIN effect ON effect.id = submission.effect WHERE submission.effect = ?1 AND effect.unit = ?2 AND effect.attempt = ?3",
            params![effect, unit.0, attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((first, Some(acted))) = found else {
        return Ok(());
    };
    let acted = ActedOn::from_stored(&acted).ok_or(Error::Corrupt {
        effect,
        column: "submission.acted_on",
        value: acted.clone(),
    })?;
    tracing::info!(
        name: "submission.refused",
        unit = unit.0,
        attempt,
        effect,
        first,
        acted = acted.stored(),
        "submission.refused"
    );
    Err(Error::SubmittedAlready {
        first,
        acted: acted.in_words(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submitter {
    Session,
    Review,
}

impl Submitter {
    pub const ALL: [Submitter; 2] = [Submitter::Session, Submitter::Review];

    pub fn kind(self) -> &'static str {
        match self {
            Submitter::Session => "session",
            Submitter::Review => "review",
        }
    }

    pub fn of_kind(kind: &str) -> Option<Submitter> {
        Submitter::ALL
            .into_iter()
            .find(|submitter| submitter.kind() == kind)
    }

    pub fn outcomes(self) -> &'static [Submitted] {
        match self {
            Submitter::Session => Submitted::OF_A_SESSION,
            Submitter::Review => Submitted::OF_A_REVIEW,
        }
    }

    pub fn offered(self) -> String {
        in_words(self.outcomes())
    }
}

fn in_words(offered: &[Submitted]) -> String {
    let names: Vec<&str> = offered.iter().map(|outcome| outcome.stored()).collect();
    match names.split_last() {
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn offered_by(
    sql: &Connection,
    effect: i64,
    submitter: Submitter,
) -> Result<Vec<Submitted>, Error> {
    let another_approach: bool = sql.query_row(
        "SELECT json_extract(input, '$.another_approach') IS NOT NULL FROM effect WHERE id = ?1",
        [effect],
        |row| row.get(0),
    )?;
    Ok(submitter
        .outcomes()
        .iter()
        .copied()
        .filter(|outcome| *outcome != Submitted::AnotherApproach || another_approach)
        .collect())
}

impl Submitted {
    pub const ALL: &[Submitted] = &[
        Submitted::Done,
        Submitted::Cant,
        Submitted::Needs,
        Submitted::HandsBack,
        Submitted::Waits,
        Submitted::Pass,
        Submitted::Fix,
        Submitted::AnotherApproach,
    ];
    pub const OF_A_SESSION: &[Submitted] = &[
        Submitted::Done,
        Submitted::Cant,
        Submitted::Needs,
        Submitted::HandsBack,
        Submitted::Waits,
    ];
    pub const OF_A_REVIEW: &[Submitted] =
        &[Submitted::Pass, Submitted::Fix, Submitted::AnotherApproach];

    pub fn stored(self) -> &'static str {
        match self {
            Submitted::Done => "done",
            Submitted::Cant => "cant",
            Submitted::Needs => "needs",
            Submitted::HandsBack => "hands_back",
            Submitted::Waits => "waits",
            Submitted::Pass => "pass",
            Submitted::Fix => "fix",
            Submitted::AnotherApproach => "another_approach",
        }
    }

    pub fn from_stored(text: &str) -> Option<Submitted> {
        Submitted::ALL
            .iter()
            .copied()
            .find(|outcome| outcome.stored() == text)
    }
}

pub fn submit(
    store: &mut Store,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    outcome: Submitted,
    report: &str,
    now: Timestamp,
) -> Result<Vec<Question>, Error> {
    if outcome == Submitted::Waits {
        return Err(Error::WaitsWithoutAJob);
    }
    record(
        store,
        (unit, attempt, effect),
        Submission {
            outcome,
            took_held_done: false,
            job: None,
            report,
            findings: &[],
        },
        now,
    )
}

pub fn submit_fix(
    store: &mut Store,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    findings: &[Finding],
    now: Timestamp,
) -> Result<(), Error> {
    if findings.is_empty() || findings.iter().any(|one| one.finding.trim().is_empty()) {
        return Err(Error::FixWithoutFindings);
    }
    record(
        store,
        (unit, attempt, effect),
        Submission {
            outcome: Submitted::Fix,
            took_held_done: false,
            job: None,
            report: &as_one_list(findings.iter().map(|one| one.finding.as_str())),
            findings,
        },
        now,
    )?;
    Ok(())
}

pub fn submit_waits(
    store: &mut Store,
    unit: UnitId,
    attempt: u32,
    effect: i64,
    job: JobId,
    report: &str,
    now: Timestamp,
) -> Result<(), Error> {
    record(
        store,
        (unit, attempt, effect),
        Submission {
            outcome: Submitted::Waits,
            took_held_done: false,
            job: Some(job),
            report,
            findings: &[],
        },
        now,
    )?;
    Ok(())
}

struct Submission<'r> {
    outcome: Submitted,
    took_held_done: bool,
    job: Option<JobId>,
    report: &'r str,
    findings: &'r [Finding],
}

pub(crate) fn take_held_done(
    store: &mut Store,
    step @ (_, _, effect): (UnitId, u32, i64),
    dir: &std::path::Path,
    now: Timestamp,
) -> Result<bool, Error> {
    let Some(report) = HeldDone::on_same_files(store.sql()?, effect, dir)? else {
        return Ok(false);
    };
    record(
        store,
        step,
        Submission {
            outcome: Submitted::Done,
            took_held_done: true,
            report: &report,
            job: None,
            findings: &[],
        },
        now,
    )?;
    Ok(true)
}

fn record(
    store: &mut Store,
    (unit, attempt, effect): (UnitId, u32, i64),
    submission: Submission<'_>,
    now: Timestamp,
) -> Result<Vec<Question>, Error> {
    let Submission {
        outcome,
        took_held_done,
        job,
        report,
        findings,
    } = submission;
    let findings = match findings {
        [] => None,
        findings => Some(serde_json::to_string(findings)?),
    };
    let held = match outcome {
        Submitted::Done if !took_held_done => {
            HeldDone::if_wanted(store, (unit, attempt, effect), report)
        }
        _ => None,
    };
    let sessions_from = store.sessions_from();
    let mut change = store.change()?;
    refuse_once_acted_on(change.sql(), (unit, attempt, effect))?;
    let submitter = open_step(&change, unit, attempt, effect)?;
    let offered = offered_by(change.sql(), effect, submitter)?;
    if !offered.contains(&outcome) {
        return Err(Error::NotThisStepsOutcome {
            outcome: outcome.stored(),
            step: submitter.kind(),
            offered: in_words(&offered),
        });
    }
    if let Some(job) = job {
        let started = started_by_session(change.sql(), unit, attempt, effect)?;
        if !started.contains(&job) {
            return Err(Error::NotStartedBySession {
                job: job.0,
                started: job_list(&started),
            });
        }
    }
    if outcome == Submitted::Done {
        let uncalled = asked_before_done(
            &mut change,
            (unit, attempt, effect),
            sessions_from,
            held,
            now,
        )?;
        if !uncalled.is_empty() {
            change.commit()?;
            return Err(Error::AskedToCallFirst {
                tools: uncalled.join(" and "),
            });
        }
    }
    let mut filed = None;
    if outcome == Submitted::Needs && tracker::asked_in(change.sql(), effect)?.is_empty() {
        filed = Some(ask_in(
            &change,
            unit,
            attempt,
            effect,
            &OwnerQuestion::of_report(report),
            now,
        )?);
    }
    let waits_on = match outcome {
        Submitted::Needs => tracker::asked_in(change.sql(), effect)?
            .into_iter()
            .map(|id| tracker::load_question(change.sql(), &QuestionRef::Id(id)))
            .collect::<Result<Vec<_>, _>>()?,
        _ => Vec::new(),
    };
    let acted_on = took_held_done.then_some(ActedOn::Result.stored());
    let recorded = change.sql().execute(
        "INSERT INTO submission (effect, outcome, report, at, job, findings, acted_on) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (effect) DO UPDATE SET outcome = excluded.outcome, report = excluded.report, at = excluded.at, job = excluded.job, findings = excluded.findings
         WHERE excluded.acted_on IS NULL",
        params![effect, outcome.stored(), report, now.as_millisecond(), job.map(|job| job.0), findings, acted_on],
    )?;
    if recorded == 0 {
        return Ok(waits_on);
    }
    change.commit()?;
    if let Some(asked) = &filed {
        log_asked(unit, attempt, effect, asked);
    }
    tracing::info!(
        name: "session.submitted",
        unit = unit.0,
        attempt,
        effect,
        outcome = outcome.stored(),
        job = job.map(|job| job.0),
        took_held_done,
        "session.submitted"
    );
    Ok(waits_on)
}
