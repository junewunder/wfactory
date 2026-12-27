use jiff::Timestamp;
use machines::Machine;
use machines::unit::{Event, State, holds_a_candidate};
use rusqlite::{Connection, params};
use serde_json::json;
use store::Store;
use strum::IntoEnumIterator;

use crate::edits::WAS;
use crate::news::bases_that_put_back;
use crate::{Cursor, Error};

struct Stood<'a> {
    table: &'static str,
    columns: &'a [(&'static str, String)],
    kept: String,
}

pub(crate) fn as_of(store: &Store, at: Timestamp) -> Result<(Connection, Cursor), Error> {
    let conn = store.read_only()?;
    conn.execute_batch("BEGIN")?;
    let last = Cursor::before(&conn, at)?;
    let at = at.as_millisecond();
    let unless_later =
        |column: &str, ended: &str| format!("CASE WHEN held.{ended} < {at} THEN held.{column} END");
    let last_move = |column: &str| {
        format!(
            "(SELECT {column} FROM transition WHERE machine = '{}' AND subject = held.id
              ORDER BY transition.id DESC LIMIT 1)",
            State::NAME
        )
    };
    let text = |column: &str| {
        format!(
            "coalesce((SELECT json_extract(detail, '$.{WAS}.{column}') FROM main.transition
              WHERE machine = '{}' AND subject = held.id AND event = '{}' AND transition.id > {}
                AND json_extract(detail, '$.{WAS}.{column}') IS NOT NULL
              ORDER BY transition.id LIMIT 1), held.{column})",
            State::NAME,
            Event::Edit,
            last.transition
        )
    };
    let with_a_candidate: Vec<String> = State::iter()
        .filter(|state| holds_a_candidate(*state))
        .map(|state| format!("'{state}'"))
        .collect();
    let tables = [
        Stood {
            table: "transition",
            columns: &[],
            kept: format!("held.id <= {}", last.transition),
        },
        Stood {
            table: "question",
            columns: &[
                ("resolved_at", unless_later("resolved_at", "resolved_at")),
                ("resolution", unless_later("resolution", "resolved_at")),
                ("chosen", unless_later("chosen", "resolved_at")),
                ("note", unless_later("note", "resolved_at")),
                ("recipient", unless_later("recipient", "posted_at")),
                ("asked_you", unless_later("asked_you", "posted_at")),
                ("posted_at", unless_later("posted_at", "posted_at")),
                ("kept_local_at", unless_later("kept_local_at", "kept_local_at")),
            ],
            kept: format!("held.id <= {}", last.question),
        },
        Stood {
            table: "unit",
            columns: &[
                ("title", text("title")),
                ("body", text("body")),
                (
                    "state",
                    format!("coalesce({}, '{}')", last_move("to_state"), State::INITIAL),
                ),
                (
                    "attempt",
                    format!(
                        "coalesce({}, 0)",
                        last_move("json_extract(detail, '$.attempt')")
                    ),
                ),
                (
                    "candidate",
                    last_move(&format!(
                        "CASE WHEN to_state IN ({}) THEN json_extract(detail, '$.candidate') END",
                        with_a_candidate.join(", ")
                    )),
                ),
            ],
            kept: format!(
                "held.created_at < {at} OR {} IS NOT NULL",
                last_move("transition.id")
            ),
        },
        Stood {
            table: "effect",
            columns: &[
                ("result", unless_later("result", "ended_at")),
                ("ended_at", unless_later("ended_at", "ended_at")),
            ],
            kept: format!("held.started_at < {at}"),
        },
        Stood {
            table: "job",
            columns: &[
                (
                    "state",
                    format!(
                        "coalesce((SELECT to_state FROM transition WHERE machine = '{}' AND subject = held.id
                           ORDER BY transition.id DESC LIMIT 1), '{}')",
                        machines::job::State::NAME,
                        machines::job::State::INITIAL
                    ),
                ),
                ("ended_at", unless_later("ended_at", "ended_at")),
                ("ending", unless_later("ending", "ended_at")),
            ],
            kept: format!("held.launched_at < {at}"),
        },
        Stood {
            table: "probe",
            columns: &[
                ("checked_at", unless_later("checked_at", "checked_at")),
                ("error", unless_later("error", "checked_at")),
                ("met_at", unless_later("met_at", "met_at")),
                ("detail", unless_later("detail", "met_at")),
                ("why", unless_later("why", "checked_at")),
                ("answered_at", unless_later("answered_at", "answered_at")),
                ("people", unless_later("people", "answered_at")),
                ("you", unless_later("you", "answered_at")),
                ("requested_since", unless_later("requested_since", "answered_at")),
                ("goes_on", unless_later("goes_on", "checked_at")),
                (
                    "needs_a_person",
                    unless_later("needs_a_person", "checked_at"),
                ),
            ],
            kept: String::from("1"),
        },
        Stood {
            table: "need",
            columns: &[],
            kept: String::from(
                "(held.on_unit IS NULL OR held.on_unit IN (SELECT id FROM unit))
                 AND (held.on_question IS NULL OR held.on_question IN (SELECT id FROM question))",
            ),
        },
        Stood {
            table: "draft_close",
            columns: &[],
            kept: format!("held.unit IN (SELECT unit FROM main.fence WHERE at < {at})"),
        },
    ];
    for table in &tables {
        shadow(&conn, table)?;
    }
    shadow_views(&conn)?;
    let broken_bases = json!(bases_that_put_back(&conn)?)
        .to_string()
        .replace('\'', "''");
    shadow(
        &conn,
        &Stood {
            table: "candidate",
            columns: &[(
                "broken_base",
                format!("json_extract('{broken_bases}', '$.\"' || held.id || '\"')"),
            )],
            kept: format!("held.handed_at < {at} OR held.id IN (SELECT candidate FROM unit)"),
        },
    )?;
    Ok((conn, last))
}

fn shadow(conn: &Connection, stood: &Stood<'_>) -> Result<(), Error> {
    let Stood {
        table,
        columns,
        kept,
    } = stood;
    let names: Vec<String> = conn
        .prepare_cached("SELECT name FROM pragma_table_info(?1, 'main') ORDER BY cid")?
        .query_map(params![table], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let shown: Vec<String> = names
        .iter()
        .map(
            |name| match columns.iter().find(|(column, _)| column == name) {
                Some((_, then)) => format!("{then} AS {name}"),
                None => format!("held.{name} AS {name}"),
            },
        )
        .collect();
    conn.execute_batch(&format!(
        "CREATE TEMP VIEW {table} AS SELECT {} FROM main.{table} AS held WHERE {kept}",
        shown.join(", ")
    ))?;
    Ok(())
}

fn shadow_views(conn: &Connection) -> Result<(), Error> {
    let views: Vec<(String, String)> = conn
        .prepare_cached("SELECT name, substr(sql, instr(sql, ' AS') + 3) FROM main.sqlite_schema WHERE type = 'view'")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (name, reads) in views {
        conn.execute_batch(&format!("CREATE TEMP VIEW {name} AS {reads}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};
    use rusqlite::Connection;
    use store::Store;
    use uuid::Uuid;

    use super::as_of;
    use crate::{HandOff, LanderTakes, NewText, Tracker};

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        conn.prepare(&format!("SELECT * FROM {table}"))
            .unwrap()
            .column_names()
            .map(String::from)
            .collect()
    }

    fn row(conn: &Connection, sql: &str) -> (String, Option<i64>) {
        conn.query_row(sql, [], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
    }

    #[test]
    fn a_table_as_of_a_time_has_the_columns_of_the_table_it_stands_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let (conn, _) = as_of(&store, Timestamp::from_second(100).unwrap()).unwrap();
        let shadowed: Vec<String> = conn
            .prepare("SELECT name FROM temp.sqlite_schema WHERE type = 'view'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for table in ["unit", "job", "candidate", "unmet_need", "check_run"] {
            assert!(shadowed.iter().any(|name| name == table), "{table}");
        }
        for table in shadowed {
            assert_eq!(
                columns(&conn, &format!("temp.{table}")),
                columns(&conn, &format!("main.{table}")),
                "{table}"
            );
        }
    }

    #[test]
    fn the_broken_base_of_a_put_back_is_read_as_of_a_time_whichever_build_wrote_it() {
        let at = |second| Timestamp::from_second(second).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let unit = tracker
            .add("wait out the break", "", "unit", at(1))
            .unwrap();
        let claim = tracker
            .claim("lane-1", SignedDuration::from_mins(5), at(1))
            .unwrap()
            .unwrap();
        let handed = HandOff {
            commit: String::from("c1"),
            base: String::from("t0"),
            checked: serde_json::json!({}),
            checks: serde_json::json!([]),
            scope: None,
        };
        let (_, candidate) = tracker
            .hand_off(unit, claim.attempt, &handed, at(1))
            .unwrap();
        tracker
            .take(at(2), None, &LanderTakes::Every)
            .unwrap()
            .unwrap();
        store
            .sql()
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                   VALUES ({unit}, 1, 1, 'rebase', '{{}}', 3000),
                          ({unit}, 1, 2, '{step}', '{{\"check\":\"tests\",\"commit\":\"t1\"}}', 3000);
                 UPDATE effect SET ended_at = 3000, result = '{{\"rebase\":\"onto\",\"onto\":\"t1\"}}' WHERE seq = 1;
                 UPDATE effect SET ended_at = 3000, result = '{{\"at_base\":\"fail\"}}' WHERE seq = 2;",
                unit = unit,
                step = crate::AT_BASE_STEP,
            ))
            .unwrap();
        Tracker::new(&mut store)
            .put_back_on_broken_base(unit, candidate, "t1", "broken at t1", at(4))
            .unwrap();
        let broken_base = |store: &Store| -> Option<String> {
            let (conn, _) = as_of(store, at(5)).unwrap();
            conn.query_row("SELECT broken_base FROM candidate", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(broken_base(&store).as_deref(), Some("t1"));
        for cause in ["'unclassified'", "json('{\"named\":\"merge refused\"}')"] {
            store
                .sql()
                .unwrap()
                .execute_batch(&format!(
                    "UPDATE transition SET detail = json_set(detail, '$.cause', {cause}) WHERE event = 'put_back'"
                ))
                .unwrap();
            let expected = (cause == "'unclassified'").then_some("t1");
            assert_eq!(broken_base(&store).as_deref(), expected, "{cause}");
        }
    }

    #[test]
    fn a_job_and_a_probe_that_ended_later_are_still_going_as_of_a_time_before() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        store
            .sql()
            .unwrap()
            .execute_batch(
                "INSERT INTO job (id, name, state, spec, launched_at, ended_at, ending)
                   VALUES (1, 'suite', 'exited', '{}', 1000, 50000, '{}');
                 INSERT INTO transition (machine, subject, at, from_state, event, to_state, actor)
                   VALUES ('job', 1, 2000, 'launching', 'started', 'running', 'lane-1'),
                          ('job', 1, 50000, 'running', 'exit', 'exited', 'lane-1');
                 INSERT INTO probe (name, arg, checked_at, met_at, detail)
                   VALUES ('released', 'v2', 50000, 50000, 'out');",
            )
            .unwrap();
        let read = |second: i64| {
            let (conn, _) = as_of(&store, Timestamp::from_second(second).unwrap()).unwrap();
            (
                row(&conn, "SELECT state, ended_at FROM job"),
                row(&conn, "SELECT name, met_at FROM probe"),
            )
        };
        let released = String::from("released");
        assert_eq!(
            read(20),
            ((String::from("running"), None), (released.clone(), None))
        );
        assert_eq!(
            read(60),
            (
                (String::from("exited"), Some(50_000)),
                (released, Some(50_000))
            )
        );
    }

    #[test]
    fn a_unit_has_the_text_it_had_as_of_a_time_before_its_edits() {
        let at = |second| Timestamp::from_second(second).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let mut tracker = Tracker::new(&mut store);
        let id = tracker.add("a", "one", "unit", at(10)).unwrap();
        for (title, body, second) in [(None, "two", 20), (Some("b"), "three", 30)] {
            let new = NewText {
                title,
                body: Some(body),
            };
            tracker.edit(id, &new, "", at(second)).unwrap();
        }
        let read = |second: i64| -> (String, String) {
            let (conn, _) = as_of(&store, at(second)).unwrap();
            conn.query_row("SELECT title, body FROM unit", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap()
        };
        let text = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        assert_eq!(read(15), text("a", "one"));
        assert_eq!(read(25), text("a", "two"));
        assert_eq!(read(35), text("b", "three"));
    }
}
