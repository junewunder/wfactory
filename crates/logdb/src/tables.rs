use std::fmt;

use rusqlite::{Connection, params};

use crate::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Database {
    Log,
    State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeUnit {
    Micros,
    Millis,
    Minutes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub time: Option<TimeUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    pub(crate) database: Database,
    pub(crate) name: String,
    pub is_view: bool,
    pub row: Option<&'static str>,
    pub columns: Vec<Column>,
}

struct Name {
    database: Database,
    name: String,
    is_view: bool,
}

struct Line {
    name: &'static str,
    row: &'static str,
    columns: &'static str,
}

impl Database {
    pub fn schema(self) -> &'static str {
        match self {
            Database::Log => "main",
            Database::State => "state",
        }
    }

    pub fn full_name(self, name: &str) -> String {
        match self {
            Database::Log => name.to_owned(),
            Database::State => format!("state.{name}"),
        }
    }

    fn lines(self) -> &'static [Line] {
        match self {
            Database::Log => LOG,
            Database::State => STATE,
        }
    }
}

impl TimeUnit {
    pub fn in_words(self) -> &'static str {
        match self {
            TimeUnit::Micros => "microseconds",
            TimeUnit::Millis => "milliseconds",
            TimeUnit::Minutes => "minutes",
        }
    }

    fn marked(mark: &str) -> Option<TimeUnit> {
        match mark {
            "us" => Some(TimeUnit::Micros),
            "ms" => Some(TimeUnit::Millis),
            "min" => Some(TimeUnit::Minutes),
            _ => None,
        }
    }
}

impl fmt::Display for Column {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        self.time
            .map_or(Ok(()), |unit| write!(f, " (time in {})", unit.in_words()))
    }
}

impl Described {
    pub fn full_name(&self) -> String {
        self.database.full_name(&self.name)
    }

    pub(crate) fn is_called(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || name.split_once('.').is_some_and(|(schema, name)| {
                schema.eq_ignore_ascii_case(self.database.schema())
                    && self.name.eq_ignore_ascii_case(name)
            })
    }
}

impl Line {
    fn columns(&self) -> impl Iterator<Item = (&'static str, Option<TimeUnit>)> {
        self.columns.split_whitespace().map(|column| {
            column
                .split_once(':')
                .map_or((column, None), |(name, mark)| {
                    (name, TimeUnit::marked(mark))
                })
        })
    }
}

fn names(conn: &Connection) -> Result<Vec<Name>, rusqlite::Error> {
    let has_the_state: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_database_list WHERE name = 'state')",
        [],
        |row| row.get(0),
    )?;
    let mut names = Vec::new();
    for database in [Database::Log, Database::State] {
        if database == Database::State && !has_the_state {
            continue;
        }
        let mut statement = conn.prepare(&format!(
            "SELECT name, type = 'view' FROM {}.sqlite_schema
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
            database.schema()
        ))?;
        for found in statement.query_map([], |row| {
            Ok(Name {
                database,
                name: row.get(0)?,
                is_view: row.get(1)?,
            })
        })? {
            names.push(found?);
        }
    }
    Ok(names)
}

pub fn described(conn: &Connection) -> Result<Vec<Described>, Error> {
    let mut columns_of = conn.prepare("SELECT name FROM pragma_table_info(?1, ?2)")?;
    let mut tables = Vec::new();
    for Name {
        database,
        name,
        is_view,
    } in names(conn)?
    {
        let line = database.lines().iter().find(|line| line.name == name);
        let columns = columns_of
            .query_map(params![name, database.schema()], |row| {
                let name: String = row.get(0)?;
                let time = line
                    .and_then(|line| line.columns().find(|(column, _)| *column == name))
                    .and_then(|(_, time)| time);
                Ok(Column { name, time })
            })?
            .collect::<Result<_, _>>()?;
        tables.push(Described {
            database,
            is_view,
            row: line.map(|line| line.row),
            columns,
            name,
        });
    }
    Ok(tables)
}

const LOG: &[Line] = &[
    Line {
        name: "command",
        row: "one wf command that ran, with whether it succeeded",
        columns: "id invocation command opened_at:us closed_at:us busy_ns ok error",
    },
    Line {
        name: "event",
        row: "one logged event; fields holds what it carries, as JSON",
        columns: "id at:us level target name span invocation fields",
    },
    Line {
        name: "span",
        row: "one stretch of work that events are logged inside; fields holds what it carries, as JSON",
        columns: "id parent invocation name target fields opened_at:us closed_at:us busy_ns idle_ns",
    },
    Line {
        name: "state_compared",
        row: "the last state change up to which the log is known to miss none, by its row in state.transition",
        columns: "id row saved_at:ms last_event",
    },
    Line {
        name: "transition",
        row: "one state change of a machine as logged; subject is the id of what changed, such as a unit",
        columns: "id at:us invocation machine subject from_state event to_state actor note detail attempt",
    },
];

const STATE: &[Line] = &[
    Line {
        name: "asked",
        row: "one question that one session asked",
        columns: "effect question",
    },
    Line {
        name: "asked_review",
        row: "one review a session with no unit asked for, with its verdict and the files it was about",
        columns: "id session change_is_for files commit_read diffed_from copy started_at:ms job state verdict said handed_in_at:ms why ended_at:ms told_at:ms work_tree branch given handed",
    },
    Line {
        name: "attempt_not_counted",
        row: "one attempt of a unit that does not count against its limit, and why",
        columns: "unit attempt why at:ms build",
    },
    Line {
        name: "branch",
        row: "the branch name of one unit",
        columns: "unit name",
    },
    Line {
        name: "branch_over_budget",
        row: "one test file that a job's output said is over its budget",
        columns: "job file says",
    },
    Line {
        name: "branch_turn",
        row: "one lander's place in the line to land on a branch",
        columns: "id branch lander alone unit candidate asked_at:ms",
    },
    Line {
        name: "brought",
        row: "the commits a session brought from its own branch when it took one attempt of a unit",
        columns: "unit attempt head base at:ms",
    },
    Line {
        name: "budget_output_read",
        row: "one job whose output was read for test files over budget",
        columns: "job at:ms",
    },
    Line {
        name: "cache_entry",
        row: "one result in the build cache, absent, being built or published",
        columns: "id key state builder used_at:ms writer name inputs",
    },
    Line {
        name: "candidate",
        row: "one commit an attempt handed over to be checked and landed",
        columns: "id unit attempt commit_sha base handed_at:ms checked checks refusal landed put_backs steps_from broken_base scope",
    },
    Line {
        name: "check_run",
        row: "one finished check of a unit's attempt, with its verdict",
        columns: "check_name commit_id tree_id verdict unit attempt ended_at:ms effect key reused_from reused_session_run",
    },
    Line {
        name: "check_wait",
        row: "one session's wait for a run of a check, which several sessions can share",
        columns: "id job server holder checkout pid process_started began_at:ms state ended_at:ms",
    },
    Line {
        name: "child",
        row: "one unit that a step of another unit, its parent, filed",
        columns: "parent unit key attempt filed_at:ms effect",
    },
    Line {
        name: "claim_confirmation",
        row: "when a unit that holds a GitHub issue next writes the date into its draft",
        columns: "unit due_at:ms",
    },
    Line {
        name: "claim_request",
        row: "one time this factory asked the holder of a silent claim for the issue, and how that ended",
        columns: "id key pull_request holder tip last_sign_at:ms token state began_at:ms asked_at:ms ended_at:ms",
    },
    Line {
        name: "dev_server_port",
        row: "one port kept for a dev server of one checkout, with the environment variable it is passed in",
        columns: "port checkout server env given_at:ms",
    },
    Line {
        name: "draft_close",
        row: "one unit whose draft pull request is still to be closed",
        columns: "unit claim pull_request url note retry_after:ms",
    },
    Line {
        name: "effect",
        row: "one step of a unit's attempt, such as a session or a check, with its input and result as JSON",
        columns: "id unit attempt seq kind input result started_at:ms ended_at:ms build session_start",
    },
    Line {
        name: "empty_look",
        row: "the last time one lane of a run looked for work and found none",
        columns: "run seat at:ms claimable",
    },
    Line {
        name: "fence",
        row: "the GitHub issue one unit holds, with its claim commit and pull request",
        columns: "unit repo issue claim pull_request url at:ms",
    },
    Line {
        name: "first_look",
        row: "one work tree as a session first found it",
        columns: "id opened_session work_tree head looked_at:ms may_miss_some",
    },
    Line {
        name: "flaky_output_read",
        row: "one job whose output was read for flaky tests",
        columns: "job unit at:ms",
    },
    Line {
        name: "flaky_test",
        row: "one test that a job's output showed to be flaky",
        columns: "job test",
    },
    Line {
        name: "found_changed",
        row: "one file that was already changed at a session's first look",
        columns: "first_look path staged untracked deleted blob",
    },
    Line {
        name: "issue_named_in_session",
        row: "one issue of this repository a person named in a session they opened",
        columns: "opened_session issue first_named_at:ms",
    },
    Line {
        name: "job",
        row: "one command run detached, with its state and how it ended",
        columns: "id name tag state spec launched_at:ms ended_at:ms ending seen",
    },
    Line {
        name: "job_folder_wait",
        row: "one wait of a job for a build folder that another holds",
        columns: "id job folder held_by holder started_at:ms ended_at:ms",
    },
    Line {
        name: "job_memory",
        row: "the most memory one job used in one minute, in bytes",
        columns: "job minute:min most held",
    },
    Line {
        name: "label",
        row: "one label on one unit",
        columns: "unit name",
    },
    Line {
        name: "lane_left_down",
        row: "one lane of a run that is no longer started again, and why",
        columns: "run lane why at:ms",
    },
    Line {
        name: "lane_wait",
        row: "one wait of a lane for room, for usage or for a build",
        columns: "id holder waits_on unit attempt memory slots until:ms why started_at:ms ended_at:ms",
    },
    Line {
        name: "last_look",
        row: "one work tree as the last session that left something there left it",
        columns: "id work_tree opened_session head looked_at:ms",
    },
    Line {
        name: "left_changed",
        row: "one file that was uncommitted at that last look, with its = 1 when that session changed it",
        columns: "last_look path staged untracked deleted blob its",
    },
    Line {
        name: "left_job",
        row: "one job that session had running at that last look",
        columns: "last_look job",
    },
    Line {
        name: "made_like",
        row: "one unit made like an earlier one",
        columns: "unit earlier",
    },
    Line {
        name: "meta",
        row: "one value kept about the store itself, such as its id",
        columns: "key value",
    },
    Line {
        name: "need",
        row: "one thing a unit waits for: a unit, a question, a probe or a time",
        columns: "id unit on_unit on_question on_probe after:ms",
    },
    Line {
        name: "opened_session",
        row: "one agent session a person opened in a checkout",
        columns: "id app session thread checkout state reached_by started_at:ms seen_at:ms ended_at:ms pid process_started parent",
    },
    Line {
        name: "operator_message",
        row: "one message for the operator, with how sending it went",
        columns: "id kind line options state created_at:ms tries try_at:ms failed_since:ms failed_at:ms last_why about",
    },
    Line {
        name: "owner_check_run",
        row: "one run of a check that a session someone opened started",
        columns: "job session check_name command time_limit_ms memory_max started_on verdict ended_on package_files",
    },
    Line {
        name: "person_command",
        row: "one command a session asked a person to run in their own terminal, and how that ended, with nothing it read or printed",
        columns: "id session reason command dir state asked_at:ms expires_at:ms pid process_started began_at:ms exit_code why ended_at:ms",
    },
    Line {
        name: "probe",
        row: "one outside condition that units wait for, with its last answer",
        columns: "id name arg checked_at:ms error met_at:ms detail why goes_on needs_a_person answered_at:ms people you requested_since",
    },
    Line {
        name: "probe_answer",
        row: "one answer of a probe that differed from the one before",
        columns: "id probe at:ms why nothing_reported",
    },
    Line {
        name: "question",
        row: "one question, with its recipient when posted and its answer once there is one",
        columns: "id name title detail options default_option asked_by_unit asked_by_attempt created_at:ms resolved_at:ms resolution chosen note default_after_ms waited_ms recipient asked_you posted_at:ms kept_local_at:ms",
    },
    Line {
        name: "review_finding",
        row: "one thing a review a session asked for found, with what the session said of it and the last answer to that; by_review is a review, or null for a person",
        columns: "id review file finding state claimed claim claimed_at:ms by_review answer answered_at:ms",
    },
    Line {
        name: "run",
        row: "one run of the factory, from up to its end, with its settings",
        columns: "id started_at:ms upped_at:ms lanes only_labels until:ms grace_ms ended_at:ms lane_kinds build build_at:ms build_schema stack_lander environment environment_at:ms hours queue_cap moving_to moving_since:ms until_empty out_of_work_at:ms finishing_since:ms finish_by:ms finished_at:ms mine",
    },
    Line {
        name: "schedule",
        row: "one scheduled function, with its last run",
        columns: "name run holder started_at:ms ended_run ended_at:ms error",
    },
    Line {
        name: "scope_seat",
        row: "the lane number kept for the lander of one scope",
        columns: "scope seat",
    },
    Line {
        name: "session_check_call",
        row: "one stretch of time a session waited for a check it called",
        columns: "id effect started_at:ms until:ms",
    },
    Line {
        name: "session_check_tree",
        row: "one check a unit's session ran itself, with the files it ran on",
        columns: "job unit check_name command time_limit_ms memory_max started_on passed_on failed_on",
    },
    Line {
        name: "session_used",
        row: "the tokens and time one session used",
        columns: "effect input_tokens cached_input_tokens output_tokens tokens_are_partial ran_ms",
    },
    Line {
        name: "submission",
        row: "how one session or review said it ended, with its report",
        columns: "effect outcome report at:ms job acted_on findings",
    },
    Line {
        name: "told_of_session",
        row: "one opened session that was told of another one where the same issue was named",
        columns: "opened_session issue other told_at:ms",
    },
    Line {
        name: "transition",
        row: "one state change of a machine as stored; subject is the id of what changed, such as a unit",
        columns: "id machine subject at:ms from_state event to_state actor note detail",
    },
    Line {
        name: "undoes",
        row: "one unit that undoes what another landed",
        columns: "unit undone",
    },
    Line {
        name: "unit",
        row: "one piece of work, with its state and who holds it",
        columns: "id title body kind state attempt holder lease_until:ms created_at:ms refusals candidate starts_from payload key priority",
    },
    Line {
        name: "unmet_need",
        row: "one need on a unit, a question or a probe that is not met yet; needs on a time are only in state.need",
        columns: "id unit on_unit on_question on_probe",
    },
];

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use rusqlite::Connection;

    use super::{Database, names};

    const TIME_ENDINGS: [&str; 5] = ["at", "until", "since", "after", "by"];

    type Tables = BTreeMap<String, BTreeSet<String>>;

    fn both(dir: &Path) -> Connection {
        let state = dir.join("state.db");
        store::Store::open(&state, uuid::Uuid::nil()).unwrap();
        let conn = crate::schema::open(&dir.join("log.db")).unwrap();
        conn.execute("ATTACH ?1 AS state", [state.to_str().unwrap()])
            .unwrap();
        conn
    }

    fn without_a_line(conn: &Connection) -> Vec<String> {
        let mut there: Tables = BTreeMap::new();
        let mut times = BTreeSet::new();
        for table in names(conn).unwrap() {
            let full = table.database.full_name(&table.name);
            let columns: Vec<(String, String)> = conn
                .prepare("SELECT name, type FROM pragma_table_info(?1, ?2)")
                .unwrap()
                .query_map([&table.name, table.database.schema()], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            for (column, holds) in &columns {
                let ending = column.rsplit('_').next().unwrap();
                if holds != "TEXT" && TIME_ENDINGS.contains(&ending) {
                    times.insert(format!("{full}.{column}"));
                }
            }
            there.insert(full, columns.into_iter().map(|(name, _)| name).collect());
        }
        let mut listed: Tables = BTreeMap::new();
        let mut problems = Vec::new();
        for database in [Database::Log, Database::State] {
            for line in database.lines() {
                let full = database.full_name(line.name);
                for (column, time) in line.columns() {
                    if time.is_none() && times.contains(&format!("{full}.{column}")) {
                        problems.push(format!("{full}.{column} has no unit"));
                    }
                }
                let columns = line.columns().map(|(name, _)| name.to_owned()).collect();
                if listed.insert(full.clone(), columns).is_some() {
                    problems.push(format!("{full} has two lines"));
                }
            }
        }
        for table in there.keys().chain(listed.keys()).collect::<BTreeSet<_>>() {
            let (Some(is), Some(says)) = (there.get(table), listed.get(table)) else {
                problems.push(format!("{table} is only in one of the two"));
                continue;
            };
            for column in is.symmetric_difference(says) {
                problems.push(format!("{table}.{column} is only in one of the two"));
            }
        }
        problems
    }

    #[test]
    fn every_table_and_column_of_both_databases_has_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let problems = without_a_line(&both(dir.path()));
        assert!(
            problems.is_empty(),
            "give LOG or STATE in crates/logdb/src/tables.rs the tables and columns the databases have, and each time column its unit, such as started_at:ms: {problems:#?}"
        );
    }

    #[test]
    fn a_table_a_view_or_a_column_added_to_either_database_is_missed() {
        let dir = tempfile::tempdir().unwrap();
        let conn = both(dir.path());
        for (added, missed) in [
            ("CREATE TABLE lamp (id INTEGER)", "lamp"),
            ("CREATE VIEW state.lit AS SELECT id FROM unit", "state.lit"),
            ("ALTER TABLE event ADD COLUMN lamp TEXT", "event.lamp"),
            (
                "ALTER TABLE state.unit ADD COLUMN lamp TEXT",
                "state.unit.lamp",
            ),
        ] {
            conn.execute_batch(added).unwrap();
            let problems = without_a_line(&conn);
            assert!(
                problems.contains(&format!("{missed} is only in one of the two")),
                "{added}: {problems:?}"
            );
        }
    }
}
