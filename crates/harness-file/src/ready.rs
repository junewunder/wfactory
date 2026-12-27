use std::path::{Component, Path};

use toml::de::DeValue;

use crate::job;
use crate::mistake::Found;
use crate::runs::{self, Command};
use crate::table::{Entry, Table, meant};

pub(crate) const KEY: &str = "ready";
const COMMAND: &str = "command";
const LOCK: &str = "lock";
const INSTALLED: &str = "installed";
const REMEDY: &str = "remedy";
pub(crate) const KEYS: &[&str] = &[COMMAND, LOCK, INSTALLED, REMEDY];

const WRITE_COMMAND: &str = "write a quick command that succeeds once the check can run, such as command = [\"test\", \"-d\", \"node_modules\"]";
const WRITE_HOW_IT_IS_TOLD: &str = "write lock = \"package-lock.json\" and installed = \"node_modules/.package-lock.json\", or a quick command that succeeds once the check can run";
const WRITE_LOCK: &str = "write the lock file, such as lock = \"package-lock.json\"";
const WRITE_INSTALLED: &str =
    "write the file its installer writes, such as installed = \"node_modules/.package-lock.json\"";
const WRITE_REMEDY: &str = "write the name of a job of this file, or a command such as remedy = \"npm ci\" or remedy = [\"make\"]";
const WRITE_READY: &str = "write ready = false for a check that needs nothing installed, or give it a table [check.NAME.ready]";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub told_by: ToldBy,
    pub remedy: Remedy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToldBy {
    Command(Command),
    SameAsLocked { lock: String, installed: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remedy {
    Job(String),
    Command(Command),
}

pub(crate) struct Shared<'t> {
    jobs: Vec<&'t str>,
    ready: Option<Ready>,
    has_a_remedy: bool,
    remedy: Option<Remedy>,
}

impl<'t> Shared<'t> {
    pub(crate) fn read(root: &Table<'t>, found: &mut Found<'_>) -> Shared<'t> {
        let jobs = root.entry(job::KEY).and_then(Entry::table);
        let jobs = jobs.iter().flat_map(|jobs| jobs.entries());
        let mut shared = Shared {
            jobs: jobs.map(|job| job.name).collect(),
            ready: None,
            has_a_remedy: false,
            remedy: None,
        };
        let Some(entry) = root.entry(KEY) else {
            return shared;
        };
        let Some(table) = entry.table() else {
            found.add(
                entry.at,
                &entry.path,
                "this is not a table",
                "write [ready] on a line of its own, with its keys below",
            );
            shared.has_a_remedy = true;
            return shared;
        };
        let (told_by, remedy) = shared.read_table(&table, found);
        shared.has_a_remedy = true;
        shared.remedy = remedy;
        shared.ready = told_by
            .zip(shared.remedy.clone())
            .map(|(told_by, remedy)| Ready { told_by, remedy });
        shared
    }

    pub(crate) fn of_check(&self, check: &Table<'_>, found: &mut Found<'_>) -> Option<Ready> {
        let Some(entry) = check.entry(KEY) else {
            return self.ready.clone();
        };
        if let DeValue::Boolean(false) = entry.value {
            return None;
        }
        let Some(table) = entry.table() else {
            found.add(
                entry.at,
                &entry.path,
                "this is neither false nor a table",
                WRITE_READY,
            );
            return None;
        };
        let (told_by, remedy) = self.read_table(&table, found);
        Some(Ready {
            told_by: told_by?,
            remedy: remedy?,
        })
    }

    fn read_table(
        &self,
        table: &Table<'_>,
        found: &mut Found<'_>,
    ) -> (Option<ToldBy>, Option<Remedy>) {
        table.allow_only(KEYS, found);
        let told_by = told_by(table, found);
        let remedy = match table.entry(REMEDY) {
            Some(entry) => self.remedy(entry, found),
            None if self.has_a_remedy => self.remedy.clone(),
            None => {
                table.is_missing(REMEDY, WRITE_REMEDY, found);
                None
            }
        };
        (told_by, remedy)
    }

    fn remedy(&self, entry: &Entry<'_>, found: &mut Found<'_>) -> Option<Remedy> {
        let Some(text) = entry.value.as_str() else {
            let command = runs::command(entry, WRITE_REMEDY, found)?;
            return told_as_written(entry, command, found);
        };
        let text = text.trim();
        if self.jobs.contains(&text) {
            return Some(Remedy::Job(text.to_owned()));
        }
        if text.contains(char::is_whitespace) {
            let command = Command::Shell(text.to_owned());
            command.record(entry, found);
            return told_as_written(entry, command, found);
        }
        let fix = match meant(text, &self.jobs) {
            Some(job) => format!("write {job}"),
            None => WRITE_REMEDY.to_owned(),
        };
        if !found.lost_a_header() {
            found.add(
                entry.at,
                &entry.path,
                format!("{text:?} is no job of this file and no command"),
                fix,
            );
        }
        None
    }
}

fn told_as_written(entry: &Entry<'_>, command: Command, found: &mut Found<'_>) -> Option<Remedy> {
    let is_on_one_line = |text: &String| {
        let mut before = 'a';
        text.chars().all(|it| {
            let fits = it == ' ' && before != ' ' || !(it.is_whitespace() || it.is_control());
            before = it;
            fits
        })
    };
    let is_told_whole = match &command {
        Command::Shell(line) => is_on_one_line(line),
        Command::Words(words) => words.iter().all(is_on_one_line),
    };
    if !is_told_whole {
        found.add(
            entry.at,
            &entry.path,
            "a session is told this command on one line, with single spaces",
            "make it a job of this file and write the name of that job",
        );
        return None;
    }
    Some(Remedy::Command(command))
}

fn told_by(table: &Table<'_>, found: &mut Found<'_>) -> Option<ToldBy> {
    let command = table.entry(COMMAND);
    let files = [LOCK, INSTALLED].map(|key| table.entry(key));
    match (command, files) {
        (Some(_), [Some(second), _] | [None, Some(second)]) => {
            found.add(
                second.at,
                &second.path,
                "a command tells already whether the check can run",
                "keep the command, or else lock and installed",
            );
            None
        }
        (Some(command), [None, None]) => {
            runs::command(command, WRITE_COMMAND, found).map(ToldBy::Command)
        }
        (None, [None, None]) => {
            table.is_missing_each([COMMAND, LOCK, INSTALLED], WRITE_HOW_IT_IS_TOLD, found);
            None
        }
        (None, [lock, installed]) => {
            let lock = path_of(table, (LOCK, lock), WRITE_LOCK, found);
            let installed = path_of(table, (INSTALLED, installed), WRITE_INSTALLED, found);
            Some(ToldBy::SameAsLocked {
                lock: lock?,
                installed: installed?,
            })
        }
    }
}

fn path_of(
    table: &Table<'_>,
    (key, entry): (&str, Option<&Entry<'_>>),
    fix: &str,
    found: &mut Found<'_>,
) -> Option<String> {
    let Some(entry) = entry else {
        table.is_missing(key, fix, found);
        return None;
    };
    let path = entry
        .value
        .as_str()
        .filter(|path| is_in_the_repository(path));
    if path.is_none() {
        found.add(
            entry.at,
            &entry.path,
            "this is no path from the top of the repository to a file in it",
            fix,
        );
    }
    let path = path?;
    if key == LOCK {
        found.references.locks.push(crate::PathAt {
            key: entry.path.clone(),
            line: found.line_at(entry.at),
            path: path.into(),
        });
    }
    Some(path.to_owned())
}

fn is_in_the_repository(path: &str) -> bool {
    let mut parts = Path::new(path).components();
    let stays = |part| matches!(part, Component::Normal(_) | Component::CurDir);
    !path.trim().is_empty() && parts.all(stays)
}
