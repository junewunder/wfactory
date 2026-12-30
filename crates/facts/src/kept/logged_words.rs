use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use jiff::Timestamp;
use logdb::Row;
use serde_json::Value;

use super::launches::{Launches, OfWhom};
use super::refusals::{asked, tells_why_refused};
use super::whose::Whose;
use super::{Goes, Held, Opened, Place, SharedRow, open};
use crate::logged::from_micros;

pub const LOGGED_WORDS: Place = Place {
    name: "logged-words",
    path: "log.db",
    holds: "what the log quotes of a unit's sessions: the command each was started with, which ends in its prompt, the names of the files that were uncommitted when it started, and what each handed in, in commit messages, pull requests, notes and questions, why the factory's sender refused a message about such a question, and why a tool refused a call. Also the questions no guide answered, the command of each other job and why one could not start, and why work a session asked for was not started",
    typed_by_a_person: true,
    count,
    remove,
};

pub const WORDS_IN_EVENTS: &[(&str, &[&str])] = &[
    (CONFLICT_MOVED, &["why"]),
    (CONFLICT_REUSED, &["why"]),
    ("gather.failed", &["why"]),
    ("gh.rate_limited", &["args"]),
    ("gh.run", &["args"]),
    ("gh.waits_out_rate_limit", &["args"]),
    ("git.locked", &["args"]),
    ("git.run", &["args"]),
    ("git.stale_lock_removed", &["args"]),
    ("grade.ended", &["why"]),
    ("guard.way", &["why"]),
    ("guide.not_found", &["question"]),
    ("handover.chosen", &["targets", "why"]),
    ("handover.failed_tests_have_no_target", &["why"]),
    ("job.found_room", &["argv"]),
    ("job.launched", &["argv"]),
    ("job.left_without_room", &["argv"]),
    ("job.memory_hold", &["argv"]),
    ("job.refused", &["argv"]),
    (STARTED_BY_OWNER_SESSION, &["run"]),
    (STARTED_BY_SESSION, &["run"]),
    ("job.waits_for_room", &["argv"]),
    ("landing.ended", &["note", "error"]),
    ("mcp.failure_not_explained", &["why"]),
    ("mcp.message_not_given", &["why"]),
    ("observe.failed", &["why"]),
    ("os.run", &["command", "failed"]),
    (
        "owner.acted",
        &["command", "latest_note", "reason", "title"],
    ),
    ("plans.made", &["died"]),
    (PROBE_MET, &["detail"]),
    ("pull_request.repair_asked_again", &["why"]),
    ("question.added", &["title", "options"]),
    ("question.resolved", &["chosen", "note"]),
    ("reading.ended", &["why"]),
    ("review.ended", &["why_no_answer"]),
    ("run.ended", &["error"]),
    (TRANSITION, &["note", DETAIL]),
    ("stack.ended", &["why"]),
    ("stack.unreadable", &["why"]),
    ("tool.called", &["why"]),
    ("tool.panicked", &["panic"]),
    ("unit.attempt_not_counted", &["why"]),
    ("unlanded.answer_unread", &[DETAIL, "why"]),
    ("wait.suspended", &["on"]),
    ("work.not_started", &["why"]),
    ("worker.selected", &[UNCOMMITTED]),
];

pub const WORDS_IN_SPANS: &[(&str, &[&str])] = &[("start_job", &["job_name"])];

const UNCOMMITTED: &str = "uncommitted_files";
const NO_FILES: &str = "[]";
const PROBE_MET: &str = "probe.met";
const STARTED_BY_OWNER_SESSION: &str = "job.started_by_owner_session";
const STARTED_BY_SESSION: &str = "job.started_by_session";
const TRANSITION: &str = "transition";
const DETAIL: &str = "detail";
const ALL_BUT_ITS_DETAIL: &[&str] = &["note"];
const JOB_MACHINE: &str = "job";
const PLANNED_COMMAND_MACHINE: &str = "planned_command";
const SAID_ON_A_PULL_REQUEST: [&str; 2] = ["comment", "reviews"];
const WORDS_OF_A_PLANNED_COMMAND: &str = "words";
const QUOTED_IN_A_TRANSITION: [&str; 4] = [
    "why",
    jobs::PROGRAM_MISSING,
    jobs::PROVIDER_UNREACHABLE,
    WORDS_OF_A_PLANNED_COMMAND,
];

const CONFLICT_MOVED: &str = "conflict.moved";
const CONFLICT_REUSED: &str = "conflict.reused";
const LAUNCHES: [&str; 7] = [
    "job.found_room",
    "job.launched",
    "job.left_without_room",
    "job.memory_hold",
    "job.refused",
    "job.waits_for_room",
    "os.run",
];
const RUNS_GIT: [&str; 3] = ["git.locked", "git.run", "git.stale_lock_removed"];
const STARTS_A_JOB: &str = "systemd-run ";
const RUNS_GH: [&str; 3] = ["gh.rate_limited", "gh.run", "gh.waits_out_rate_limit"];
const GIVES_A_MESSAGE: [&str; 1] = [" -m "];
const GIVES_A_TEXT: [&str; 9] = [
    " --title ",
    " -t ",
    "title=",
    " --body ",
    " -b ",
    " --comment ",
    " -c ",
    "body=",
    "--comment=",
];
const STEPS_OF_A_SESSION: [&str; 2] = [lane::SESSION_STEP, lane::REVIEW_STEP];
const UNIT_MACHINE: &str = "unit";

struct Quote {
    row: Row,
    fields: &'static [&'static str],
    held: Vec<Held>,
}

fn rows_wanted() -> String {
    let names = WORDS_IN_EVENTS
        .iter()
        .map(|(name, _)| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("SELECT id, at, name, span, fields FROM event WHERE name IN ({names}) ORDER BY id")
}

fn spans_wanted() -> String {
    let names = WORDS_IN_SPANS
        .iter()
        .map(|(name, _)| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("SELECT id, opened_at, name, fields FROM span WHERE name IN ({names}) ORDER BY id")
}

fn number(fields: &Value, name: &str) -> Option<i64> {
    fields.get(name).and_then(Value::as_i64)
}

fn is_of(machine: &str, fields: &Value) -> bool {
    fields.get("machine").is_some_and(|named| named == machine)
}

fn job_named_in(name: &str, fields: &Value) -> Option<i64> {
    match name {
        STARTED_BY_OWNER_SESSION | STARTED_BY_SESSION => number(fields, "job"),
        TRANSITION => number(fields, "id").filter(|_| is_of(JOB_MACHINE, fields)),
        _ => number(fields, "id").filter(|_| LAUNCHES.contains(&name)),
    }
}

fn fields_to_cut(
    name: &str,
    listed: &'static [&'static str],
    fields: &Value,
) -> &'static [&'static str] {
    let quotes_in_its_detail = [JOB_MACHINE, PLANNED_COMMAND_MACHINE]
        .iter()
        .any(|machine| is_of(machine, fields));
    if name == TRANSITION && !quotes_in_its_detail {
        ALL_BUT_ITS_DETAIL
    } else {
        listed
    }
}

fn unit_named_in(fields: &Value) -> Option<i64> {
    let asked_for = || {
        let arg = fields.get("arg")?.as_str()?;
        lane::unit_of_pr_arg(arg).map(|unit| unit.0)
    };
    let moved = is_of(UNIT_MACHINE, fields)
        .then(|| number(fields, "id"))
        .flatten();
    number(fields, "unit")
        .or_else(|| number(fields, "asked_by_unit"))
        .or(moved)
        .or_else(asked_for)
}

fn gives_a_text_after(flags: &[&str], words: &str) -> bool {
    flags
        .iter()
        .flat_map(|flag| words.split(flag).skip(1))
        .any(|text| !is_only_its_length(text))
}

fn is_only_its_length(text: &str) -> bool {
    text.strip_prefix('(')
        .map(|text| text.strip_prefix("left out, ").unwrap_or(text))
        .map(|text| text.trim_start_matches(|c: char| c.is_ascii_digit()))
        .is_some_and(|text| text.starts_with(" bytes)"))
}

fn holds_one_of(keys: &[&str], detail: &str) -> bool {
    serde_json::from_str::<Value>(detail)
        .is_ok_and(|detail| keys.iter().any(|key| detail.get(key).is_some()))
}

fn may_quote(name: &str, field: &str, words: &str) -> bool {
    if name == TRANSITION && field == DETAIL {
        holds_one_of(&QUOTED_IN_A_TRANSITION, words)
    } else if name == PROBE_MET {
        holds_one_of(&SAID_ON_A_PULL_REQUEST, words)
    } else if [STARTED_BY_OWNER_SESSION, STARTED_BY_SESSION].contains(&name)
        || WORDS_IN_SPANS.iter().any(|(span, _)| *span == name)
    {
        words.contains(' ')
    } else if RUNS_GIT.contains(&name) {
        gives_a_text_after(&GIVES_A_MESSAGE, words)
    } else if RUNS_GH.contains(&name) {
        gives_a_text_after(&GIVES_A_TEXT, words)
    } else if name == "os.run" {
        words.contains(STARTS_A_JOB)
    } else if field == UNCOMMITTED {
        words != NO_FILES
    } else {
        !words.is_empty()
    }
}

fn bytes_quoted(name: &str, words: &[&str], fields: &Value) -> usize {
    words
        .iter()
        .filter_map(|field| Some((*field, fields.get(field)?.as_str()?)))
        .filter(|(field, words)| may_quote(name, field, words))
        .map(|(_, words)| words.len())
        .sum()
}

pub(super) fn held_by_each(
    of: Vec<OfWhom>,
    row: SharedRow,
    at: Timestamp,
    bytes: u64,
) -> Vec<Held> {
    let (bytes, shared_bytes) = if of.len() > 1 {
        (0, BTreeMap::from([(row, bytes)]))
    } else {
        (bytes, BTreeMap::new())
    };
    of.into_iter()
        .map(|(unit, sessions)| Held {
            sessions,
            unit,
            first: Some(at),
            last: Some(at),
            bytes,
            shared_bytes: shared_bytes.clone(),
            whole_file: None,
        })
        .collect()
}

fn quote(
    row: Row,
    at: Timestamp,
    fields: &'static [&'static str],
    bytes: usize,
    of: Vec<OfWhom>,
) -> anyhow::Result<Option<Quote>> {
    if of.is_empty() {
        return Ok(None);
    }
    Ok(Some(Quote {
        row,
        fields,
        held: held_by_each(of, SharedRow::Logged(row), at, bytes as u64),
    }))
}

fn quotes_in_spans(opened: &Opened, launches: &Launches<'_>) -> anyhow::Result<Vec<Quote>> {
    let mut quotes = Vec::new();
    for row in opened.reader.query(&spans_wanted())?.rows {
        let [span, at, Value::String(name), Value::String(fields)] = row.as_slice() else {
            continue;
        };
        let words = WORDS_IN_SPANS.iter().find(|(span, _)| span == name);
        let Some((id, (_, words))) = span.as_i64().zip(words) else {
            continue;
        };
        let bytes = bytes_quoted(name, words, &serde_json::from_str(fields)?);
        if bytes > 0 {
            let of = launches.of_whom(None, launches.around(span));
            let at = from_micros(at.as_i64().unwrap_or_default())?;
            quotes.extend(quote(Row::Span(id), at, words, bytes, of)?);
        }
    }
    Ok(quotes)
}

fn quotes(state_dir: &Path) -> anyhow::Result<Vec<Quote>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let whose = Whose::read(&opened)?;
    let launches = Launches::read(&opened, &whose)?;
    let asked = asked(&opened)?;
    let mut asked_by: HashMap<i64, i64> = HashMap::new();
    let mut quotes = quotes_in_spans(&opened, &launches)?;
    for row in opened.reader.query(&rows_wanted())?.rows {
        let [
            Value::Number(id),
            Value::Number(at),
            Value::String(name),
            span,
            Value::String(fields),
        ] = row.as_slice()
        else {
            continue;
        };
        let Some((event, words)) = id
            .as_i64()
            .zip(WORDS_IN_EVENTS.iter().find(|(event, _)| event == name))
            .map(|(id, (_, words))| (id, *words))
        else {
            continue;
        };
        let fields: Value = serde_json::from_str(fields)?;
        let question = number(&fields, "question");
        if let Some((question, unit)) = question.zip(number(&fields, "asked_by_unit")) {
            asked_by.insert(question, unit);
        }
        let words = fields_to_cut(name, words, &fields);
        let bytes = bytes_quoted(name, words, &fields);
        if bytes == 0 {
            continue;
        }
        let around = launches.around(span);
        let its_job = if name == "os.run" {
            let command = fields.get("command").and_then(Value::as_str);
            command.and_then(|command| launches.job_started_by(command))
        } else {
            job_named_in(name, &fields)
        };
        let its_session = its_job.and_then(|job| whose.jobs.get(&job));
        let refused = number(&fields, "id")
            .filter(|_| tells_why_refused(&fields))
            .and_then(|message| asked.get(&message));
        let unit = unit_named_in(&fields)
            .or_else(|| asked_by.get(&question?).copied())
            .or_else(|| around.and_then(|around| around.unit))
            .or_else(|| {
                its_session
                    .and_then(|job| job.attempt)
                    .map(|(unit, _)| unit)
            });
        let starts_a_session = its_session.is_some()
            || around
                .and_then(|around| around.step.as_deref())
                .is_some_and(|step| STEPS_OF_A_SESSION.contains(&step));
        let of_unit = || unit.map_or_else(Vec::new, |unit| whose.of_unit(unit));
        let of: Vec<OfWhom> = if let Some(asked) = refused {
            asked
                .by_units
                .iter()
                .filter(|unit| whose.a_session_ran_for(**unit))
                .map(|unit| (Some(*unit), whose.of_unit(*unit)))
                .collect()
        } else if [CONFLICT_MOVED, CONFLICT_REUSED].contains(&name.as_str()) {
            let sessions = whose.of_settled_conflict(event);
            let settled_by_one = !sessions.is_empty();
            settled_by_one
                .then_some((unit, sessions))
                .into_iter()
                .collect()
        } else if its_job.is_none() && !LAUNCHES.contains(&name.as_str()) {
            match unit {
                Some(unit) if whose.a_session_ran_for(unit) => vec![(Some(unit), of_unit())],
                Some(_) => Vec::new(),
                None => around
                    .and_then(|around| launches.of_a_session_around(around))
                    .map(|sessions| (None, sessions))
                    .into_iter()
                    .collect(),
            }
        } else if starts_a_session {
            let of_it = match (unit, its_job) {
                (None, Some(job)) => whose.of_job(job),
                _ => of_unit(),
            };
            vec![(unit, of_it)]
        } else if let Some(known) = its_job.and_then(|job| launches.of_job(job)) {
            known.to_vec()
        } else if name == "os.run" {
            Vec::new()
        } else {
            launches.of_whom(fields.get("tag").and_then(Value::as_str), around)
        };
        let at = match refused {
            Some(asked) => asked.told_at,
            None => from_micros(at.as_i64().unwrap_or_default())?,
        };
        quotes.extend(quote(Row::Event(event), at, words, bytes, of)?);
    }
    Ok(quotes)
}

pub(super) fn of_whom(held: &Held) -> OfWhom {
    (held.unit, held.sessions.clone())
}

pub(super) fn together(quotes: impl IntoIterator<Item = Held>) -> Vec<Held> {
    let mut units: BTreeMap<OfWhom, Held> = BTreeMap::new();
    for held in quotes {
        match units.get_mut(&of_whom(&held)) {
            Some(known) => {
                known.first = known.first.min(held.first);
                known.last = known.last.max(held.last);
                known.bytes += held.bytes;
                known.shared_bytes.extend(held.shared_bytes);
            }
            None => {
                units.insert(of_whom(&held), held);
            }
        }
    }
    units.into_values().collect()
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let quotes = quotes(state_dir)?;
    Ok(together(quotes.into_iter().flat_map(|quote| quote.held)))
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    let log = wf::log_path(state_dir);
    if !log.try_exists()? {
        return Ok(());
    }
    let quotes = quotes(state_dir)?;
    let whole = together(quotes.iter().flat_map(|quote| quote.held.clone()));
    let going: Vec<OfWhom> = whole
        .iter()
        .filter(|held| goes(held))
        .map(of_whom)
        .collect();
    let cuts: Vec<(Row, &[&str])> = quotes
        .iter()
        .filter(|quote| {
            let mut held = quote.held.iter();
            held.any(|held| going.contains(&of_whom(held)))
        })
        .map(|quote| (quote.row, quote.fields))
        .collect();
    Ok(logdb::cut(&log, &cuts)?)
}

#[cfg(test)]
mod tests {
    use super::may_quote;

    #[test]
    fn a_job_that_ended_or_was_started_by_its_name_alone_quotes_nothing() {
        for (name, field, words, quotes) in [
            (
                "transition",
                "detail",
                r#"{"ended":"exited","code":0}"#,
                false,
            ),
            (
                "transition",
                "detail",
                r#"{"ended":"lost","why":"no greet"}"#,
                true,
            ),
            (
                "transition",
                "detail",
                r#"{"program_missing":"greet"}"#,
                true,
            ),
            ("transition", "note", "no greet", true),
            (
                "probe.met",
                "detail",
                r#"{"pr":"merged","commit":"abc"}"#,
                false,
            ),
            (
                "probe.met",
                "detail",
                r#"{"pr":"closed","comment":"a: no"}"#,
                true,
            ),
            ("job.started_by_session", "run", "test", false),
            ("job.started_by_session", "run", "test -p small --lib", true),
            ("start_job", "job_name", "test", false),
            ("start_job", "job_name", "test -p small --lib", true),
        ] {
            assert_eq!(
                may_quote(name, field, words),
                quotes,
                "{name} {field} {words}"
            );
        }
    }

    #[test]
    fn a_text_given_to_git_or_gh_is_told_from_one_the_log_left_out() {
        for (name, words, quotes) in [
            ("git.run", "commit -q -m unit 1: Greet\n\na report", true),
            ("git.run", "commit -q -m (left out, 23 bytes)", false),
            ("git.run", "commit -q -m (see the report)", true),
            ("git.run", "rev-parse HEAD", false),
            ("gh.run", "pr edit 6 --title Greet --body a report", true),
            ("gh.run", "pr edit 6 --title Greet --body (8 bytes)", true),
            (
                "gh.run",
                "pr edit 6 --title (5 bytes) --body (8 bytes)",
                false,
            ),
            (
                "gh.run",
                "api repos/o/r/issues -f title=Greet -f body=(8 bytes)",
                true,
            ),
            (
                "gh.run",
                "api repos/o/r/issues -f title=(5 bytes) -f body=(8 bytes)",
                false,
            ),
            (
                "gh.run",
                "api repos/o/r/issues/6/comments -f body=a report",
                true,
            ),
            (
                "gh.run",
                "api repos/o/r/issues/6/comments -f body=(8 bytes)",
                false,
            ),
            ("gh.run", "pr view 6 --json state", false),
            ("os.run", "systemd-run --user -- claude", true),
            ("os.run", "systemctl --user stop wf-6", false),
        ] {
            assert_eq!(may_quote(name, "args", words), quotes, "{name} {words}");
        }
    }
}
