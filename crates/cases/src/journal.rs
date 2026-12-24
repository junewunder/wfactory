mod gathers;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, bail, ensure};
use jiff::Timestamp;
use lane::{Submitted, Submitter};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracker::{On, PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP, QuestionRef};
use wf::UnitId;

use crate::cut::Cut;
use crate::fingerprint::{Fingerprint, digest_of_files};
use crate::given::{Began, Given};
use crate::manifest::Past;
use crate::trial::ASSIGNMENT;

use self::gathers::Gathers;
pub use self::gathers::{Choice, Kept};

pub(crate) const DATABASE: &str = "state.db";

#[derive(Debug)]
pub(crate) struct Assignment {
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) given: Given,
}

pub(crate) struct Journaled {
    pub(crate) head: String,
    pub(crate) assignment: Assignment,
}

#[derive(Debug)]
pub(crate) struct Worked {
    pub(crate) unit_title: String,
    pub(crate) base: String,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) landed: Option<String>,
    pub(crate) took: Timestamp,
    pub(crate) own_branch: String,
    pub(crate) own_pull_requests: Vec<u64>,
    pub(crate) choices: Vec<Choice>,
}

struct Received {
    base: String,
    head: String,
    files: BTreeMap<String, String>,
    gathers: Gathers,
}

struct Attempt {
    unit: i64,
    steps: Vec<Step>,
    received: Received,
}

pub(crate) struct Evidence {
    pub(crate) issue: Option<String>,
    pub(crate) decision: Decision,
}

pub(crate) enum Decision {
    Asked,
    Needs,
    Neither,
    Unknown,
}

#[derive(Deserialize)]
struct SessionResult {
    said: String,
}

struct Step {
    id: i64,
    seq: u32,
    kind: String,
    input: String,
    result: Option<String>,
    started_at: i64,
    build: Option<String>,
}

#[derive(Deserialize)]
struct WorkspaceInput {
    from_candidate: Option<Value>,
    starts_from: Option<String>,
}

#[derive(Deserialize)]
struct WorkspaceResult {
    base: String,
    head: String,
}

impl Step {
    fn read<T: DeserializeOwned>(&self, column: &str, text: &str) -> anyhow::Result<T> {
        serde_json::from_str(text).with_context(|| {
            format!(
                "cannot read the {column} of its journaled {} step (effect {})",
                self.kind, self.id
            )
        })
    }

    fn input<T: DeserializeOwned>(&self) -> anyhow::Result<T> {
        self.read("input", &self.input)
    }

    fn result<T: DeserializeOwned>(&self) -> anyhow::Result<Option<T>> {
        self.result
            .as_deref()
            .map(|text| self.read("result", text))
            .transpose()
    }
}

pub(crate) fn holds_unit(state_dir: &Path, key: &str) -> anyhow::Result<bool> {
    let path = state_dir.join(DATABASE);
    let there = path
        .try_exists()
        .with_context(|| format!("cannot look for the journal at {}", path.display()))?;
    if !there {
        return Ok(false);
    }
    open(&path)?
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM unit WHERE key = ?1)",
            [key],
            |row| row.get(0),
        )
        .with_context(|| {
            format!(
                "cannot tell whether the journal at {} holds the unit {key:?}",
                path.display()
            )
        })
}

pub(crate) fn assignment(
    state_dir: &Path,
    past: &Past,
    recorded: Option<&Fingerprint>,
) -> anyhow::Result<Journaled> {
    let conn = open(&state_dir.join(DATABASE))?;
    let (key, attempt) = (&past.unit, past.attempt);
    let Attempt {
        unit,
        steps,
        received:
            Received {
                head,
                files,
                gathers,
                ..
            },
    } = the_attempt(&conn, key, attempt, Some(&past.base))?;
    let given = given(state_dir, UnitId(unit), attempt, &steps)?;
    let files = match recorded_with_later_gathers(past, recorded, &gathers)? {
        Some(recorded) => recorded,
        None => also_told(past, files)?,
    };
    Ok(Journaled {
        head,
        assignment: Assignment { files, given },
    })
}

fn recorded_with_later_gathers(
    past: &Past,
    recorded: Option<&Fingerprint>,
    gathers: &Gathers,
) -> anyhow::Result<Option<BTreeMap<String, String>>> {
    let (Some(recorded), Some(files)) = (recorded, gathers.whole_attempt()) else {
        return Ok(None);
    };
    let files = also_told(past, files)?;
    Ok((digest_of_files(&files) == recorded.of_its_files()).then_some(files))
}

fn also_told(
    past: &Past,
    mut files: BTreeMap<String, String>,
) -> anyhow::Result<BTreeMap<String, String>> {
    if let Some(also_told) = &past.also_told {
        also_told.add_to(&mut files)?;
    }
    Ok(files)
}

pub(crate) fn evidence(conn: &Connection, past: &Past) -> anyhow::Result<Evidence> {
    let (key, attempt) = (&past.unit, past.attempt);
    let (steps, mut files) = match units_with_the_attempt(conn, key, attempt)?[..] {
        [] => bail!("the journal holds no attempt {attempt} of a unit with the key {key:?}"),
        [unit] => {
            let steps = steps(conn, unit, attempt)?;
            if let Some(workspace) = steps.iter().find(|step| step.kind == "workspace") {
                started_at(workspace, Some(&past.base))?;
            }
            let files = Gathers::of(&steps)
                .and_then(|gathers| gathers.given_to_the_first_session())
                .unwrap_or_default();
            (steps, files)
        }
        _ => {
            let entry = the_attempt(conn, key, attempt, Some(&past.base))?;
            (entry.steps, entry.received.files)
        }
    };
    Ok(Evidence {
        issue: files.remove(ASSIGNMENT),
        decision: decision(conn, &steps),
    })
}

fn decision(conn: &Connection, steps: &[Step]) -> Decision {
    let mut saw_session = false;
    let mut complete = true;
    for step in steps
        .iter()
        .filter(|step| step.kind == Submitter::Session.kind())
    {
        saw_session = true;
        match tracker::asked_in(conn, step.id) {
            Ok(asked) if !asked.is_empty() => return Decision::Asked,
            Ok(_) => (),
            Err(_) => complete = false,
        }
        match step.result::<SessionResult>() {
            Ok(Some(result)) if result.said == Submitted::Needs.stored() => return Decision::Needs,
            Ok(Some(_)) => (),
            Ok(None) | Err(_) => complete = false,
        }
    }
    if saw_session && complete {
        Decision::Neither
    } else {
        Decision::Unknown
    }
}

pub(crate) fn worked(state_dir: &Path, asked: &Cut<'_>) -> anyhow::Result<Worked> {
    let conn = open(&state_dir.join(DATABASE))?;
    let Cut {
        unit: key, attempt, ..
    } = *asked;
    let Attempt {
        unit,
        steps,
        received:
            Received {
                base,
                files,
                gathers,
                ..
            },
    } = match asked.only {
        Some(unit) => the_attempt_of(&conn, unit, asked)?,
        None => the_attempt(&conn, key, attempt, asked.base)?,
    };
    Ok(Worked {
        unit_title: conn.query_row("SELECT title FROM unit WHERE id = ?1", [unit], |row| {
            row.get(0)
        })?,
        base,
        files,
        landed: landed_since(&conn, unit, attempt)
            .context("cannot read which revision of the unit landed")?,
        took: took_at(&steps)?,
        own_branch: tracker::branch_of(&conn, UnitId(unit))?,
        own_pull_requests: own_pull_requests(&conn, UnitId(unit))
            .context("cannot read which pull requests are the unit's own")?,
        choices: gathers.choices(),
    })
}

fn took_at(steps: &[Step]) -> anyhow::Result<Timestamp> {
    let first = steps
        .iter()
        .filter(|step| step.kind == "gather")
        .map(|step| step.started_at)
        .min()
        .context(
            "the journal holds no gather of the attempt, so when it took its issue is not known",
        )?;
    Timestamp::from_millisecond(first).context("the journal has no time for the attempt's gather")
}

fn own_pull_requests(conn: &Connection, unit: UnitId) -> anyhow::Result<Vec<u64>> {
    let journaled: Vec<i64> = conn
        .prepare(
            "SELECT number FROM (
               SELECT coalesce(json_extract(result, '$.number'), json_extract(input, '$.number')) AS number
               FROM effect WHERE unit = ?1 AND kind IN (?2, ?3)
             ) WHERE number IS NOT NULL",
        )?
        .query_map(
            params![unit.0, PULL_REQUEST_STEP, PULL_REQUEST_LANDED_STEP],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()?;
    let mut own = journaled
        .into_iter()
        .map(u64::try_from)
        .collect::<Result<Vec<_>, _>>()?;
    let of_its_claim = tracker::fence_of(conn, unit)?.and_then(|fence| fence.pull_request);
    own.extend(of_its_claim.map(|pull_request| pull_request.number));
    Ok(own)
}

fn read_attempt(
    conn: &Connection,
    unit: i64,
    attempt: u32,
    base: Option<&str>,
) -> anyhow::Result<Attempt> {
    let steps = steps(conn, unit, attempt)?;
    let received = as_its_worker_got_it(&steps, base)?;
    Ok(Attempt {
        unit,
        steps,
        received,
    })
}

fn the_attempt_of(conn: &Connection, unit: UnitId, asked: &Cut<'_>) -> anyhow::Result<Attempt> {
    let Cut {
        unit: key, attempt, ..
    } = *asked;
    ensure!(
        units_with_the_attempt(conn, key, attempt)?.contains(&unit.0),
        "the journal holds no attempt {attempt} of unit {unit}, whose key is {key:?}"
    );
    let own = read_attempt(conn, unit.0, attempt, asked.base)
        .with_context(|| format!("cannot replay attempt {attempt} of unit {unit}"))?;
    the_attempt(conn, key, attempt, Some(&own.received.base)).with_context(|| {
        format!("a case's file names its unit by key and base, and those do not tell unit {unit} from another")
    })
}

fn the_attempt(
    conn: &Connection,
    key: &str,
    attempt: u32,
    base: Option<&str>,
) -> anyhow::Result<Attempt> {
    let units = units_with_the_attempt(conn, key, attempt)?;
    let read = |unit| read_attempt(conn, unit, attempt, base);
    match units[..] {
        [] => bail!("the journal holds no attempt {attempt} of a unit with the key {key:?}"),
        [unit] => read(unit),
        _ => {
            let mut fitting: Vec<Attempt> =
                units.iter().filter_map(|unit| read(*unit).ok()).collect();
            let bases: Vec<String> = fitting
                .iter()
                .map(|attempt| attempt.received.base.clone())
                .collect();
            match (fitting.pop(), fitting.is_empty(), base) {
                (Some(only), true, _) => Ok(only),
                (Some(_), false, None) => bail!(
                    "{} units with the key {key:?} hold a whole assignment at attempt {attempt}: choose one by its base with --base: {}",
                    bases.len(),
                    bases.join(", ")
                ),
                (_, _, base) => bail!(
                    "{} units with the key {key:?} have an attempt {attempt}, and not exactly one of them holds a whole assignment{}",
                    units.len(),
                    base.map(|base| format!(" at the base {base}"))
                        .unwrap_or_default()
                ),
            }
        }
    }
}

fn landed_since(conn: &Connection, unit: i64, attempt: u32) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "WITH landing (attempt, revision) AS (
           SELECT attempt, CASE json_type(result)
               WHEN 'object' THEN json_extract(result, '$.commit')
               ELSE json_extract(result, '$') END
             FROM effect WHERE unit = ?1 AND kind = ?3 AND result IS NOT NULL
           UNION ALL
           SELECT attempt, json_extract(input, '$.commit')
             FROM effect WHERE unit = ?1 AND kind = 'push' AND json_extract(result, '$.push') = 'landed'
           UNION ALL
           SELECT attempt, landed FROM candidate WHERE unit = ?1 AND landed IS NOT NULL
         )
         SELECT revision FROM landing WHERE attempt >= ?2 ORDER BY attempt DESC LIMIT 1",
        params![unit, attempt, PULL_REQUEST_LANDED_STEP],
        |row| row.get(0),
    )
    .optional()
}

fn given(state_dir: &Path, unit: UnitId, attempt: u32, steps: &[Step]) -> anyhow::Result<Given> {
    let Some(first) = steps.iter().find(|step| step.kind == "session") else {
        return Ok(Given::by_no_session());
    };
    Given::by(Began {
        input: first.input()?,
        build: first.build.clone(),
        sent_prompt: &wf::sent_prompt_path(state_dir, unit, attempt, first.seq),
    })
}

pub(crate) fn open(path: &Path) -> anyhow::Result<Connection> {
    let open = || {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_handler(Some(os::retry_while_busy))?;
        Ok::<_, rusqlite::Error>(conn)
    };
    open().with_context(|| format!("cannot read the journal at {}", path.display()))
}

pub(crate) fn asked_as_its_last_session_stopped(
    conn: &Connection,
    unit: UnitId,
    attempt: u32,
) -> anyhow::Result<Vec<On>> {
    let last: Option<(i64, Option<String>)> = conn
        .query_row(
            "SELECT effect.id, submission.outcome FROM effect
             LEFT JOIN submission ON submission.effect = effect.id
             WHERE effect.unit = ?1 AND effect.attempt = ?2 AND effect.kind = ?3
             ORDER BY effect.seq DESC LIMIT 1",
            params![unit.0, attempt, Submitter::Session.kind()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((session, Some(outcome))) = last else {
        return Ok(Vec::new());
    };
    if Submitted::from_stored(&outcome) != Some(Submitted::Needs) {
        return Ok(Vec::new());
    }
    Ok(tracker::asked_in(conn, session)?
        .into_iter()
        .map(|id| On::Question(QuestionRef::Id(id)))
        .collect())
}

fn units_with_the_attempt(conn: &Connection, key: &str, attempt: u32) -> anyhow::Result<Vec<i64>> {
    Ok(conn
        .prepare(
            "SELECT id FROM unit WHERE key = ?1
             AND EXISTS (SELECT 1 FROM effect WHERE effect.unit = unit.id AND attempt = ?2)
             ORDER BY id",
        )?
        .query_map(params![key, attempt], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn steps(conn: &Connection, unit: i64, attempt: u32) -> anyhow::Result<Vec<Step>> {
    Ok(conn
        .prepare(
            "SELECT id, seq, kind, input, result, build, started_at FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind IN ('workspace', 'gather', 'gather_pictures', 'session') ORDER BY seq",
        )?
        .query_map(params![unit, attempt], |row| {
            Ok(Step {
                id: row.get(0)?,
                seq: row.get(1)?,
                kind: row.get(2)?,
                input: row.get(3)?,
                result: row.get(4)?,
                build: row.get(5)?,
                started_at: row.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn as_its_worker_got_it(steps: &[Step], asked: Option<&str>) -> anyhow::Result<Received> {
    let workspace = steps
        .iter()
        .find(|step| step.kind == "workspace")
        .context("the journal holds no workspace step of the attempt, so its base is not known")?;
    let WorkspaceResult { base, head } = started_at(workspace, asked)?;
    ensure!(
        steps.iter().all(|step| step.kind != lane::PICTURES_STEP),
        "the attempt's worker was given pictures, and a case holds text only: choose an attempt without them"
    );
    let gathers = Gathers::of(steps)?;
    let files = gathers.given_to_the_first_session()?;
    ensure!(
        !files.is_empty(),
        "the journal holds no finished gather from before the attempt's first session, and what its worker was given is read from nowhere else"
    );
    Ok(Received {
        base,
        head,
        files,
        gathers,
    })
}

fn started_at(workspace: &Step, asked: Option<&str>) -> anyhow::Result<WorkspaceResult> {
    let started: WorkspaceInput = workspace.input()?;
    ensure!(
        started.from_candidate.is_none(),
        "the attempt started from an earlier attempt's candidate, not from its base: choose an attempt that started afresh"
    );
    if let Some(commit) = started.starts_from {
        bail!(
            "the attempt started from {commit}, which its unit was added with, not from its base"
        );
    }
    let result: WorkspaceResult = workspace
        .result()?
        .context("the attempt's workspace step never finished, so its base is not known")?;
    if let Some(asked) = asked.filter(|asked| *asked != result.base) {
        bail!(
            "its base is given as {asked}, and the journal has the attempt at {}: correct the base",
            result.base
        );
    }
    Ok(result)
}
