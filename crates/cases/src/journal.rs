use std::collections::BTreeMap;
use std::path::{Component, Path};

use anyhow::{Context, bail, ensure};
use lane::{Submitted, Submitter};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracker::{On, QuestionRef};
use wf::UnitId;

use crate::given::{Began, Given};
use crate::manifest::Manifest;

pub(crate) const DATABASE: &str = "state.db";

#[derive(Debug)]
pub(crate) struct Assignment {
    pub(crate) head: String,
    pub(crate) files: BTreeMap<String, String>,
    pub(crate) given: Given,
}

struct Step {
    id: i64,
    seq: u32,
    kind: String,
    input: String,
    result: Option<String>,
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

#[derive(Deserialize)]
struct GatherInput {
    name: String,
}

#[derive(Deserialize)]
#[serde(tag = "gathered", rename_all = "snake_case")]
enum GatherResult {
    Content { content: String },
    Failed { why: String },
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

pub(crate) fn assignment(state_dir: &Path, manifest: &Manifest) -> anyhow::Result<Assignment> {
    let conn = open(&state_dir.join(DATABASE))?;
    let (key, attempt) = (&manifest.unit, manifest.attempt);
    let units = units_with_the_attempt(&conn, key, attempt)?;
    let read = |unit: i64| -> anyhow::Result<Assignment> {
        let steps = steps(&conn, unit, attempt)?;
        let (head, files) = as_its_worker_got_it(&steps, manifest)?;
        let given = given(state_dir, UnitId(unit), attempt, &steps)?;
        Ok(Assignment { head, files, given })
    };
    match units[..] {
        [] => bail!("the journal holds no attempt {attempt} of a unit with the key {key:?}"),
        [unit] => read(unit),
        _ => {
            let mut fitting: Vec<Assignment> =
                units.iter().filter_map(|unit| read(*unit).ok()).collect();
            match (fitting.pop(), fitting.is_empty()) {
                (Some(only), true) => Ok(only),
                _ => bail!(
                    "{} units with the key {key:?} have an attempt {attempt}, and not exactly one of them holds a whole assignment at the base {}",
                    units.len(),
                    manifest.base
                ),
            }
        }
    }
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
            "SELECT id, seq, kind, input, result, build FROM effect
             WHERE unit = ?1 AND attempt = ?2 AND kind IN ('workspace', 'gather', 'session') ORDER BY seq",
        )?
        .query_map(params![unit, attempt], |row| {
            Ok(Step {
                id: row.get(0)?,
                seq: row.get(1)?,
                kind: row.get(2)?,
                input: row.get(3)?,
                result: row.get(4)?,
                build: row.get(5)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

fn as_its_worker_got_it(
    steps: &[Step],
    manifest: &Manifest,
) -> anyhow::Result<(String, BTreeMap<String, String>)> {
    let workspace = steps
        .iter()
        .find(|step| step.kind == "workspace")
        .context("the journal holds no workspace step of the attempt, so its base is not known")?;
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
    let WorkspaceResult { base, head } = workspace
        .result()?
        .context("the attempt's workspace step never finished, so its base is not known")?;
    ensure!(
        base == manifest.base,
        "its base is {}, and the journal has the attempt at {base}: correct the base in its file",
        manifest.base
    );
    let mut files = BTreeMap::new();
    for step in steps.iter().filter(|step| step.kind == "gather") {
        let GatherInput { name } = step.input()?;
        ensure!(
            is_one_file_name(&name),
            "the journal names a gathered file {name:?}, which is not one file name"
        );
        let content = match step.result()? {
            Some(GatherResult::Content { content }) => content,
            Some(GatherResult::Failed { why }) => {
                bail!("the attempt could not gather {name}: {why}")
            }
            None => bail!("the attempt never finished gathering {name}"),
        };
        if files
            .insert(name.clone(), content.clone())
            .is_some_and(|earlier| earlier != content)
        {
            bail!("the attempt gathered {name} twice with different content");
        }
    }
    ensure!(
        !files.is_empty(),
        "the journal holds no finished gather of the attempt, and what its worker was given is read from nowhere else"
    );
    Ok((head, files))
}

fn is_one_file_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(only)) if only == name)
        && components.next().is_none()
}
