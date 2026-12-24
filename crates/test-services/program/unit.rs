use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::Duration;

use crate::{Refused, c, here};

pub const SUFFIX: &str = ".service";
pub const NOT_SET: &str = "[not set]";
const UNIT_FILE: &str = ".unit";
const BETWEEN_FIELDS: &str = "\0";

pub struct Locked {
    _held: File,
}

pub fn locked() -> Result<Locked> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(units().join(".lock"))?;
    file.lock()?;
    Ok(Locked { _held: file })
}

#[derive(Clone)]
pub struct Unit {
    pub active: String,
    pub sub: String,
    pub result: String,
    pub code: i32,
    pub status: i32,
    pub pid: i32,
    pub ended_at: String,
    pub memory_peak: String,
    pub cpu_ns: String,
    pub stop_timeout: Duration,
    pub command: String,
    pub minder: Option<i32>,
    pub stop_asked: bool,
    pub environment: Vec<String>,
}

impl Unit {
    pub fn not_loaded() -> Unit {
        Unit {
            active: String::from("inactive"),
            sub: String::from("dead"),
            result: String::from("success"),
            code: 0,
            status: 0,
            pid: 0,
            ended_at: String::new(),
            memory_peak: String::from(NOT_SET),
            cpu_ns: String::from(NOT_SET),
            stop_timeout: Duration::from_secs(90),
            command: String::new(),
            minder: None,
            stop_asked: false,
            environment: Vec::new(),
        }
    }

    fn written(&self) -> String {
        let fields = [
            self.active.clone(),
            self.sub.clone(),
            self.result.clone(),
            self.code.to_string(),
            self.status.to_string(),
            self.pid.to_string(),
            self.ended_at.clone(),
            self.memory_peak.clone(),
            self.cpu_ns.clone(),
            self.stop_timeout.as_millis().to_string(),
            self.command.clone(),
            self.minder.unwrap_or(0).to_string(),
            self.stop_asked.to_string(),
        ];
        let entries = self.environment.iter().cloned();
        fields
            .into_iter()
            .chain(entries)
            .collect::<Vec<_>>()
            .join(BETWEEN_FIELDS)
    }

    fn parse(text: &str) -> Option<Unit> {
        let mut fields = text.split(BETWEEN_FIELDS);
        let mut next = || fields.next().map(String::from);
        Some(Unit {
            active: next()?,
            sub: next()?,
            result: next()?,
            code: next()?.parse().ok()?,
            status: next()?.parse().ok()?,
            pid: next()?.parse().ok()?,
            ended_at: next()?,
            memory_peak: next()?,
            cpu_ns: next()?,
            stop_timeout: Duration::from_millis(next()?.parse().ok()?),
            command: next()?,
            minder: Some(next()?.parse().ok()?).filter(|pid| *pid != 0),
            stop_asked: next()?.parse().ok()?,
            environment: fields.map(String::from).collect(),
        })
    }
}

pub fn units() -> PathBuf {
    here().join("units")
}

fn path_of(name: &str) -> PathBuf {
    units().join(format!("{name}{UNIT_FILE}"))
}

pub fn read(name: &str) -> Result<Option<Unit>> {
    let text = match std::fs::read_to_string(path_of(name)) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        read => read?,
    };
    match Unit::parse(&text) {
        Some(unit) => Ok(Some(unit)),
        None => Err(Error::other(format!(
            "the file of unit {name} is not one: {text:?}"
        ))),
    }
}

pub fn read_loaded(name: &str) -> Result<Unit> {
    read(name)?.ok_or_else(|| Error::other(format!("the file of unit {name} is gone")))
}

pub fn write(name: &str, unit: &Unit) -> Result<()> {
    let partial = units().join(format!("{name}.{}.partial", std::process::id()));
    std::fs::write(&partial, unit.written())?;
    std::fs::rename(partial, path_of(name))
}

pub fn unload(name: &str) -> Result<()> {
    std::fs::remove_file(path_of(name))
}

pub fn loaded() -> Result<Vec<(String, Unit)>> {
    let entries = match std::fs::read_dir(units()) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        read => read?,
    };
    let mut names = Vec::new();
    for entry in entries {
        let file = entry?.file_name();
        names.extend(
            file.to_string_lossy()
                .strip_suffix(UNIT_FILE)
                .map(String::from),
        );
    }
    names.sort_unstable();
    let mut found = Vec::new();
    for name in names {
        if let Some(unit) = read(&name)? {
            found.push((name, unit));
        }
    }
    Ok(found)
}

pub fn lives(pid: i32) -> bool {
    let stat = text_of(&format!("/proc/{pid}/stat"));
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| !["Z", "X"].contains(&state))
}

fn minder_was_killed(unit: Option<&Unit>) -> bool {
    unit.and_then(|unit| unit.minder)
        .is_some_and(|minder| !lives(minder))
}

pub fn with_a_living_minder(name: &str) -> std::result::Result<Option<Unit>, Refused> {
    let mut unit = read(name)?;
    if minder_was_killed(unit.as_ref()) {
        unit = read(name)?;
        if minder_was_killed(unit.as_ref()) {
            return Err(Refused::because(format!(
                "the process that minds {name} was killed, so how it ends is unknown"
            )));
        }
    }
    Ok(unit)
}

fn text_of(path: &str) -> String {
    std::fs::read(path).map_or_else(
        |_| String::new(),
        |read| String::from_utf8_lossy(&read).into_owned(),
    )
}

pub fn processes_below(minder: i32) -> Result<Vec<i32>> {
    let others: Vec<i32> = loaded()?
        .iter()
        .filter_map(|(_, unit)| unit.minder)
        .filter(|other| *other != minder)
        .collect();
    let (mut found, mut left) = (Vec::new(), vec![minder]);
    while let Some(parent) = left.pop() {
        let tasks = format!("/proc/{parent}/task");
        let Ok(threads) = std::fs::read_dir(&tasks) else {
            continue;
        };
        for thread in threads.flatten() {
            let thread = thread.file_name();
            let children = text_of(&format!("{tasks}/{}/children", thread.display()));
            for child in children.split_whitespace().flat_map(str::parse) {
                if others.contains(&child) {
                    continue;
                }
                left.push(child);
                if lives(child) {
                    found.push(child);
                }
            }
        }
    }
    Ok(found)
}

pub fn memory_of(processes: &[i32]) -> u64 {
    let pages: u64 = processes
        .iter()
        .filter_map(|pid| {
            text_of(&format!("/proc/{pid}/statm"))
                .split_whitespace()
                .nth(1)?
                .parse::<u64>()
                .ok()
        })
        .sum();
    pages * c::page_size()
}
