use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::Value;

use super::launches::{Launches, OfWhom};
use super::whose::Whose;
use super::{Goes, Held, Place, open};
use crate::logged::from_micros;

pub const LOGGED_WORDS: Place = Place {
    name: "logged-words",
    path: "log.db",
    holds: "what the log quotes of a unit's sessions: the command each was started with, which ends in its prompt, and what each handed in, in commit messages, pull requests, notes and questions. Also the command of each other job",
    typed_by_a_person: true,
    count,
    remove,
};

pub const WORDS_IN_EVENTS: [(&str, &[&str]); 26] = [
    (CONFLICT_MOVED, &["why"]),
    ("gather.failed", &["why"]),
    ("gh.rate_limited", &["args"]),
    ("gh.run", &["args"]),
    ("gh.waits_out_rate_limit", &["args"]),
    ("git.locked", &["args"]),
    ("git.run", &["args"]),
    ("git.stale_lock_removed", &["args"]),
    ("grade.ended", &["why"]),
    ("handover.chosen", &["why"]),
    ("job.found_room", &["argv"]),
    ("job.launched", &["argv"]),
    ("job.left_without_room", &["argv"]),
    ("job.refused", &["argv"]),
    ("job.waits_for_room", &["argv"]),
    ("landing.ended", &["note", "error"]),
    ("observe.failed", &["why"]),
    ("os.run", &["command", "failed"]),
    ("owner.acted", &["latest_note", "reason", "title"]),
    ("question.added", &["title", "options"]),
    ("question.resolved", &["chosen", "note"]),
    ("reading.ended", &["why"]),
    ("run.ended", &["error"]),
    ("transition", &["note"]),
    ("unit.attempt_not_counted", &["why"]),
    ("wait.suspended", &["on"]),
];

const CONFLICT_MOVED: &str = "conflict.moved";
const LAUNCHES: [&str; 6] = [
    "job.found_room",
    "job.launched",
    "job.left_without_room",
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
    event: i64,
    fields: &'static [&'static str],
    held: Vec<Held>,
}

fn rows_wanted() -> String {
    let names = WORDS_IN_EVENTS
        .map(|(name, _)| format!("'{name}'"))
        .join(", ");
    format!("SELECT id, at, name, span, fields FROM event WHERE name IN ({names}) ORDER BY id")
}

fn number(fields: &Value, name: &str) -> Option<i64> {
    fields.get(name).and_then(Value::as_i64)
}

fn unit_named_in(fields: &Value) -> Option<i64> {
    let moved = fields
        .get("machine")
        .is_some_and(|machine| machine == UNIT_MACHINE)
        .then(|| number(fields, "id"))
        .flatten();
    number(fields, "unit")
        .or_else(|| number(fields, "asked_by_unit"))
        .or(moved)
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

fn may_quote(name: &str, words: &str) -> bool {
    if RUNS_GIT.contains(&name) {
        gives_a_text_after(&GIVES_A_MESSAGE, words)
    } else if RUNS_GH.contains(&name) {
        gives_a_text_after(&GIVES_A_TEXT, words)
    } else if name == "os.run" {
        words.contains(STARTS_A_JOB)
    } else {
        !words.is_empty()
    }
}

fn quotes(state_dir: &Path) -> anyhow::Result<Vec<Quote>> {
    let Some(opened) = open(state_dir)? else {
        return Ok(Vec::new());
    };
    let whose = Whose::read(&opened)?;
    let launches = Launches::read(&opened, &whose)?;
    let mut asked_by: HashMap<i64, i64> = HashMap::new();
    let mut quotes = Vec::new();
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
        let bytes: usize = words
            .iter()
            .filter_map(|field| fields.get(field)?.as_str())
            .filter(|words| may_quote(name, words))
            .map(str::len)
            .sum();
        if bytes == 0 {
            continue;
        }
        let around = launches.around(span);
        let its_job = if name == "os.run" {
            let command = fields.get("command").and_then(Value::as_str);
            command.and_then(|command| launches.job_started_by(command))
        } else {
            number(&fields, "id").filter(|_| name.starts_with("job."))
        };
        let its_session = its_job.and_then(|job| whose.jobs.get(&job));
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
        let of: Vec<OfWhom> = if name == CONFLICT_MOVED {
            let sessions = whose.of_settled_conflict(event);
            let settled_by_one = !sessions.is_empty();
            settled_by_one
                .then_some((unit, sessions))
                .into_iter()
                .collect()
        } else if !LAUNCHES.contains(&name.as_str()) {
            match unit {
                Some(unit) if whose.a_session_ran_for(unit) => vec![(Some(unit), of_unit())],
                Some(_) => Vec::new(),
                None => around
                    .map(|around| around.sessions(&whose))
                    .filter(|sessions| !sessions.is_empty())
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
        } else if let Some(job) = its_job {
            launches.of_job(job).to_vec()
        } else if name == "os.run" {
            Vec::new()
        } else {
            launches.of_whom(fields.get("tag").and_then(Value::as_str), around)
        };
        if of.is_empty() {
            continue;
        }
        let at = Some(from_micros(at.as_i64().unwrap_or_default())?);
        let mut bytes = bytes as u64;
        let held = of.into_iter().map(|(unit, sessions)| Held {
            sessions,
            unit,
            first: at,
            last: at,
            bytes: std::mem::take(&mut bytes),
        });
        quotes.push(Quote {
            event,
            fields: words,
            held: held.collect(),
        });
    }
    Ok(quotes)
}

fn of_whom(held: &Held) -> OfWhom {
    (held.unit, held.sessions.clone())
}

fn together(quotes: impl IntoIterator<Item = Held>) -> Vec<Held> {
    let mut units: BTreeMap<OfWhom, Held> = BTreeMap::new();
    for held in quotes {
        match units.get_mut(&of_whom(&held)) {
            Some(known) => {
                known.first = known.first.min(held.first);
                known.last = known.last.max(held.last);
                known.bytes += held.bytes;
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
    let cuts: Vec<(i64, &[&str])> = quotes
        .iter()
        .filter(|quote| {
            let mut held = quote.held.iter();
            held.any(|held| going.contains(&of_whom(held)))
        })
        .map(|quote| (quote.event, quote.fields))
        .collect();
    Ok(logdb::cut(&log, &cuts)?)
}

#[cfg(test)]
mod tests {
    use super::may_quote;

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
            assert_eq!(may_quote(name, words), quotes, "{name} {words}");
        }
    }
}
