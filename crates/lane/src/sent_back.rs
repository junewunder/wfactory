use std::fmt::Display;

use rusqlite::{Connection, params};
use tracker::{PULL_REQUEST_SYNC_STEP, UnitId};

use crate::Error;
use crate::pull_request::{PULL_REQUEST_FINDINGS_STEP, PrSaid};

const MOST_NAMED: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SentBackFor {
    Conflict { files: Vec<String> },
    FailedChecks { checks: Vec<String> },
    ChangesRequested,
    Remarks,
    AnotherFix,
}

impl SentBackFor {
    fn is_conflict(&self) -> bool {
        matches!(self, SentBackFor::Conflict { .. })
    }
}

fn some_of(names: &[String]) -> String {
    let shown = names[..names.len().min(MOST_NAMED)].join(", ");
    match names.len().saturating_sub(MOST_NAMED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

impl Display for SentBackFor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SentBackFor::Conflict { files } if files.is_empty() => {
                write!(f, "a conflict with the base branch")
            }
            SentBackFor::Conflict { files } => {
                write!(f, "a conflict with the base branch in {}", some_of(files))
            }
            SentBackFor::FailedChecks { checks } if checks.is_empty() => {
                write!(f, "failed checks")
            }
            SentBackFor::FailedChecks { checks } => {
                write!(f, "failed checks: {}", some_of(checks))
            }
            SentBackFor::ChangesRequested => write!(f, "changes a review asked for"),
            SentBackFor::Remarks => write!(f, "remarks made on it"),
            SentBackFor::AnotherFix => write!(f, "a fix its lane found it still needed"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SentBack(pub Vec<SentBackFor>);

impl Display for SentBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(last) = self.0.last() else {
            return write!(f, "It was never sent back.");
        };
        let times = self.0.len();
        let conflicts = self.0.iter().filter(|why| why.is_conflict()).count();
        match (times, conflicts) {
            (1, _) => write!(f, "It was sent back once, for {last}."),
            (_, 0) => write!(f, "It was sent back {times} times, the last for {last}."),
            (_, all) if all == times => write!(
                f,
                "It was sent back {times} times, each for a conflict, the last for {last}."
            ),
            (_, some) => write!(
                f,
                "It was sent back {times} times, {some} of them for a conflict, the last for {last}."
            ),
        }
    }
}

struct Round {
    head: Option<String>,
    why: SentBackFor,
}

fn said_by(said: PrSaid) -> SentBackFor {
    match said {
        PrSaid::Conflicts { .. } => SentBackFor::Conflict { files: Vec::new() },
        PrSaid::ChecksFailed { checks, .. } | PrSaid::QueueChecksFailed { checks, .. } => {
            SentBackFor::FailedChecks {
                checks: checks.into_iter().map(|check| check.name).collect(),
            }
        }
        PrSaid::ChangesRequested { .. } => SentBackFor::ChangesRequested,
        PrSaid::Remarks { .. } => SentBackFor::Remarks,
        PrSaid::Merged { .. }
        | PrSaid::Closed { .. }
        | PrSaid::Moved { .. }
        | PrSaid::QueueEntry { .. }
        | PrSaid::QueueRemoved { .. }
        | PrSaid::ChecksPassed
        | PrSaid::HoldsLostCommits => SentBackFor::AnotherFix,
    }
}

type Step = (
    i64,
    String,
    Option<String>,
    bool,
    Option<String>,
    Option<String>,
);

pub(crate) fn sent_back(
    conn: &Connection,
    unit: UnitId,
    pull_request: u32,
) -> Result<SentBack, Error> {
    let steps: Vec<Step> = conn
        .prepare(
            "SELECT id, kind, json_extract(input, '$.head'),
               coalesce(json_extract(input, '$.merge_base_branch'), 0),
               json_extract(result, '$.conflicted'), json_extract(input, '$.said')
             FROM effect
             WHERE unit = ?1 AND kind IN (?2, ?3) AND json_extract(input, '$.number') = ?4
               AND (kind = ?3 OR result IS NOT NULL)
             ORDER BY id",
        )?
        .query_map(
            params![
                unit.0,
                PULL_REQUEST_SYNC_STEP,
                PULL_REQUEST_FINDINGS_STEP,
                pull_request
            ],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?
        .collect::<Result<_, _>>()?;
    let mut rounds: Vec<Round> = Vec::new();
    for (effect, kind, head, merges_the_base, conflicted, said) in steps {
        let corrupt = |column, value: &str| Error::Corrupt {
            effect,
            column,
            value: value.to_owned(),
        };
        if kind == PULL_REQUEST_SYNC_STEP {
            let files: Vec<String> = match conflicted {
                Some(files) => {
                    serde_json::from_str(&files).map_err(|_| corrupt("result", &files))?
                }
                None => Vec::new(),
            };
            let why = if merges_the_base {
                SentBackFor::Conflict { files }
            } else {
                SentBackFor::AnotherFix
            };
            rounds.retain(|round| round.head.is_none() || round.head != head);
            rounds.push(Round { head, why });
        } else if let (Some(round), Some(said)) = (rounds.last_mut(), said)
            && round.head == head
            && !matches!(&round.why, SentBackFor::Conflict { files } if !files.is_empty())
        {
            round.why = said_by(serde_json::from_str(&said).map_err(|_| corrupt("input", &said))?);
        }
    }
    Ok(SentBack(
        rounds.into_iter().map(|round| round.why).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use serde_json::{Value, json};
    use store::Store;
    use tracker::{PULL_REQUEST_SYNC_STEP, Tracker, UnitId};
    use uuid::Uuid;

    use super::{SentBack, SentBackFor, sent_back};
    use crate::pull_request::PULL_REQUEST_FINDINGS_STEP;

    fn journal(store: &Store, unit: UnitId, kind: &str, input: &Value, result: &Value) {
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, 1, (SELECT count(*) FROM effect), ?2, ?3, 1)",
            rusqlite::params![unit.0, kind, input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 2 WHERE id = ?2",
            rusqlite::params![result.to_string(), sql.last_insert_rowid()],
        )
        .unwrap();
    }

    #[test]
    fn each_head_sent_back_counts_once_with_what_was_said_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let unit = Tracker::new(&mut store)
            .add("change it", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
        let sync = |number: u32, head: &str, merges: bool, conflicted: &[&str]| {
            let input = json!({ "number": number, "head": head, "merge_base_branch": merges });
            let result = json!({ "head": head, "conflicted": conflicted });
            journal(&store, unit, PULL_REQUEST_SYNC_STEP, &input, &result);
        };
        let said = |head: &str, said: Value| {
            let input = json!({ "number": 7, "head": head, "said": said });
            journal(
                &store,
                unit,
                PULL_REQUEST_FINDINGS_STEP,
                &input,
                &json!("found"),
            );
        };
        let read = || sent_back(store.sql().unwrap(), unit, 7).unwrap();
        assert_eq!(read(), SentBack::default());

        sync(8, "other", true, &["src/other.rs"]);
        sync(7, "one", true, &["src/a.rs"]);
        sync(7, "one", true, &["src/a.rs"]);
        let conflict = SentBackFor::Conflict {
            files: vec![String::from("src/a.rs")],
        };
        assert_eq!(read(), SentBack(vec![conflict.clone()]));
        said("one", json!({ "pr": "checks_failed", "checks": [] }));
        assert_eq!(
            read(),
            SentBack(vec![conflict.clone()]),
            "the stack lander leaves out a conflict by failing its check"
        );
        sync(7, "two", false, &[]);
        said("two", json!({ "pr": "changes_requested", "reviews": [] }));
        assert_eq!(
            read(),
            SentBack(vec![conflict, SentBackFor::ChangesRequested])
        );
        assert_eq!(
            read().to_string(),
            "It was sent back 2 times, 1 of them for a conflict, the last for changes a review asked for."
        );
        sync(7, "three", false, &[]);
        assert_eq!(read().0.last(), Some(&SentBackFor::AnotherFix));
    }
}
