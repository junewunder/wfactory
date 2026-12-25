use std::collections::BTreeMap;
use std::fmt;
use std::fs::{File, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use toml_edit::{Document, DocumentMut, Item, TableLike, Value};

use crate::limit_for_a_while::{SetForAWhile, Step, path_beside};
use crate::{
    BadMachineFile, ForAWhile, LimitStands, LimitsNow, MachineLimits, SLOT_NAME_RULE, is_slot_name,
    parse_size,
};

const MEMORY_RESERVE: &str = "memory_reserve";
const SLOTS: &str = "slots";
const LAST_CHANGES: &str = "changes.json";
const LOCK: &str = "lock";
const NEW_FILE_MODE: u32 = 0o666;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Limit {
    MemoryReserve,
    Slot(String),
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Limit::MemoryReserve => f.write_str(MEMORY_RESERVE),
            Limit::Slot(name) => write!(f, "{SLOTS}.{name}"),
        }
    }
}

impl Serialize for Limit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl FromStr for Limit {
    type Err = String;

    fn from_str(text: &str) -> Result<Limit, String> {
        if text == MEMORY_RESERVE {
            return Ok(Limit::MemoryReserve);
        }
        let Some((SLOTS, name)) = text.split_once('.') else {
            return Err(format!(
                "{text:?} is not a machine limit: give {MEMORY_RESERVE}, or {SLOTS}.<name> for a slot, such as {SLOTS}.heavy"
            ));
        };
        if !is_slot_name(name) {
            return Err(format!("{name:?} {SLOT_NAME_RULE}"));
        }
        Ok(Limit::Slot(name.to_owned()))
    }
}

impl Limit {
    pub fn all_in(limits: &MachineLimits) -> Vec<Limit> {
        let reserve = limits.memory_reserve.map(|_| Limit::MemoryReserve);
        let slots = limits.slots.keys().cloned().map(Limit::Slot);
        reserve.into_iter().chain(slots).collect()
    }

    pub fn value_in(&self, limits: &MachineLimits) -> Option<u64> {
        match self {
            Limit::MemoryReserve => limits.memory_reserve,
            Limit::Slot(name) => limits.slots.get(name).copied().map(u64::from),
        }
    }

    pub(crate) fn put_in(&self, limits: &mut MachineLimits, value: u64) -> Result<(), String> {
        match self {
            Limit::MemoryReserve => limits.memory_reserve = Some(value),
            Limit::Slot(name) => {
                let jobs =
                    u32::try_from(value).map_err(|_| format!("{value} is too large for {self}"))?;
                limits.slots.insert(name.clone(), jobs);
            }
        }
        Ok(())
    }

    pub fn parse_value(&self, text: &str) -> Result<u64, String> {
        match self {
            Limit::MemoryReserve if text == "0" => Ok(0),
            Limit::MemoryReserve => parse_size(text),
            Limit::Slot(_) => text.parse::<u32>().map(u64::from).map_err(|_| {
                format!("{text:?} is not how many jobs {self} admits at once: give a whole number such as 2")
            }),
        }
    }

    pub fn in_words(&self, value: u64) -> String {
        let units = [(40, "T"), (30, "G"), (20, "M"), (10, "K")];
        let unit = units
            .iter()
            .find(|(shift, _)| value > 0 && value.trailing_zeros() >= *shift);
        match (self, unit) {
            (Limit::MemoryReserve, Some((shift, unit))) => format!("{}{unit}", value >> shift),
            _ => value.to_string(),
        }
    }

    fn written(&self, value: u64) -> Result<Value, String> {
        match self {
            Limit::MemoryReserve if value > 0 => Ok(Value::from(self.in_words(value))),
            _ => i64::try_from(value)
                .map(Value::from)
                .map_err(|_| format!("{value} is too large for {self}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastChange {
    pub at: Timestamp,
    pub by: String,
    pub why: String,
    pub from: Option<u64>,
    pub to: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_for_a_while: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewLimit {
    Lasting(u64),
    ForAWhile { value: u64, until: Timestamp },
    Unset,
}

impl NewLimit {
    pub fn check(&self, limit: &Limit, set_at: Timestamp) -> Result<(), NotChanged> {
        match *self {
            NewLimit::ForAWhile { until, .. } if until <= set_at => Err(NotChanged::AlreadyOver {
                limit: limit.clone(),
                until,
                set_at,
            }),
            NewLimit::ForAWhile { .. } | NewLimit::Lasting(_) | NewLimit::Unset => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub from: LimitStands,
    pub to: LimitStands,
}

#[derive(Debug, thiserror::Error)]
pub enum NotChanged {
    #[error(transparent)]
    BadMachineFile(#[from] BadMachineFile),
    #[error("{limit} was not changed: with it, {path} would not be one wf reads: {why}")]
    WouldNotBeRead {
        limit: Limit,
        path: PathBuf,
        why: String,
    },
    #[error(
        "{limit} is not set for a while that would be over at once: {until} is not later than {set_at:.0}, when it would be set"
    )]
    AlreadyOver {
        limit: Limit,
        until: Timestamp,
        set_at: Timestamp,
    },
    #[error(transparent)]
    Illegal(#[from] machines::Illegal),
    #[error("{limit} is not set in {path}, so there is nothing to unset")]
    NotSet { limit: Limit, path: PathBuf },
    #[error("cannot {what} {path}: {error}")]
    Io {
        what: &'static str,
        path: PathBuf,
        error: std::io::Error,
    },
    #[error(
        "{path} does not hold the last change of each limit: {error}. Move it away to start a new record"
    )]
    BadRecord {
        path: PathBuf,
        error: serde_json::Error,
    },
    #[error(
        "{limit} is changed in {machine_file}, but not what is kept beside it, which is who changed it and why, and any value it has for a while: {why}"
    )]
    ChangedOnlyThere {
        limit: Limit,
        machine_file: PathBuf,
        change: Box<Change>,
        why: Box<NotChanged>,
    },
    #[error("{limit} is changed, but who changed it and why is not on record: {why}")]
    ChangedUnrecorded {
        limit: Limit,
        change: Box<Change>,
        why: Box<NotChanged>,
    },
}

fn cannot<'a>(what: &'static str, path: &'a Path) -> impl Fn(std::io::Error) -> NotChanged + 'a {
    move |error| NotChanged::Io {
        what,
        path: path.to_path_buf(),
        error,
    }
}

fn text_if_there(path: &Path) -> Result<Option<String>, NotChanged> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(cannot("read", path)(error)),
    }
}

pub fn last_changes(machine_file: &Path) -> Result<BTreeMap<String, LastChange>, NotChanged> {
    let path = machine_file.with_extension(LAST_CHANGES);
    let Some(text) = text_if_there(&path)? else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_str(&text).map_err(|error| NotChanged::BadRecord { path, error })
}

pub fn change_limit(
    machine_file: &Path,
    limit: &Limit,
    new: NewLimit,
    (by, why): (&str, &str),
    now: Timestamp,
) -> Result<Change, NotChanged> {
    new.check(limit, now)?;
    let dir = machine_file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(cannot("create", dir))?;
    let lock = machine_file.with_extension(LOCK);
    let _locked = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .and_then(|opened| opened.lock().map(|()| opened))
        .map_err(cannot("lock", &lock))?;

    let from = LimitsNow::read(machine_file, now)?.of(limit);
    let (lasting, for_a_while) = match new {
        NewLimit::Lasting(value) => (Some(value), None),
        NewLimit::Unset if from == LimitStands::default() => {
            return Err(NotChanged::NotSet {
                limit: limit.clone(),
                path: machine_file.to_path_buf(),
            });
        }
        NewLimit::Unset => (None, None),
        NewLimit::ForAWhile { value, until } => {
            let set = ForAWhile {
                value,
                until,
                at: now,
                by: by.to_owned(),
                why: why.to_owned(),
            };
            (from.lasting, Some(set))
        }
    };
    let to = LimitStands {
        lasting,
        for_a_while,
    };
    if from == to {
        return Ok(Change { from, to });
    }

    let text = text_if_there(machine_file)?.unwrap_or_default();
    let with = |value: Option<u64>| {
        match value {
            Some(value) => with_limit(&text, limit, value),
            None => without_limit(&text, limit),
        }
        .and_then(|changed| holds(limit, value, &changed).map(|()| changed))
        .map_err(|why| NotChanged::WouldNotBeRead {
            limit: limit.clone(),
            path: machine_file.to_path_buf(),
            why,
        })
    };
    if let Some(set) = &to.for_a_while {
        with(Some(set.value))?;
    }
    let limits = if from.lasting == to.lasting {
        None
    } else {
        Some(Prepared::beside(machine_file, &with(to.lasting)?)?)
    };
    let record = if to.for_a_while.is_some() {
        None
    } else {
        let change = LastChange {
            at: now,
            by: by.to_owned(),
            why: why.to_owned(),
            from: from.lasting,
            to: to.lasting,
            ended_for_a_while: from.for_a_while.as_ref().map(|set| set.value),
        };
        Some(recorded(machine_file, limit, change)?)
    };

    let mut set_for_a_while = SetForAWhile::read(machine_file)?;
    let mut steps = set_for_a_while.end_what_is_over(now)?;
    steps.extend(set_for_a_while.change(limit, &from, to.for_a_while.clone(), (by, why))?);
    let for_a_while = if steps.is_empty() {
        None
    } else {
        Some(prepared_json(&path_beside(machine_file), &set_for_a_while)?)
    };

    let change = Change { from, to };
    let is_changed_there = limits.is_some();
    limits.map_or(Ok(()), Prepared::replace)?;
    match for_a_while.map_or(Ok(()), Prepared::replace) {
        Err(why) if is_changed_there => {
            return Err(NotChanged::ChangedOnlyThere {
                limit: limit.clone(),
                machine_file: machine_file.to_path_buf(),
                change: Box::new(change),
                why: Box::new(why),
            });
        }
        beside => beside?,
    }
    steps.iter().for_each(Step::log);
    match record.map_or(Ok(()), Prepared::replace) {
        Err(why) => Err(NotChanged::ChangedUnrecorded {
            limit: limit.clone(),
            change: Box::new(change),
            why: Box::new(why),
        }),
        Ok(()) => Ok(change),
    }
}

fn recorded(
    machine_file: &Path,
    limit: &Limit,
    change: LastChange,
) -> Result<Prepared, NotChanged> {
    let mut changes = last_changes(machine_file)?;
    changes.insert(limit.to_string(), change);
    prepared_json(&machine_file.with_extension(LAST_CHANGES), &changes)
}

fn prepared_json(path: &Path, kept: &impl Serialize) -> Result<Prepared, NotChanged> {
    let text = serde_json::to_string_pretty(kept)
        .map_err(|error| cannot("write", path)(std::io::Error::from(error)))?;
    Prepared::beside(path, &format!("{text}\n"))
}

fn holds(limit: &Limit, value: Option<u64>, text: &str) -> Result<(), String> {
    let read = limit.value_in(&MachineLimits::parse(text)?);
    if read == value {
        return Ok(());
    }
    Err(format!(
        "{limit} would read as {read:?} in place of {value:?}"
    ))
}

struct Prepared {
    target: PathBuf,
    file: NamedTempFile,
}

impl Prepared {
    fn beside(path: &Path, text: &str) -> Result<Prepared, NotChanged> {
        let failed = cannot("write", path);
        let target = match std::fs::canonicalize(path) {
            Err(error) if error.kind() == ErrorKind::NotFound && !path.is_symlink() => {
                path.to_path_buf()
            }
            followed => followed.map_err(&failed)?,
        };
        let mut file = tempfile::Builder::new()
            .permissions(Permissions::from_mode(NEW_FILE_MODE))
            .tempfile_in(target.parent().unwrap_or(Path::new(".")))
            .map_err(&failed)?;
        file.write_all(text.as_bytes()).map_err(&failed)?;
        if let Ok(stands) = std::fs::metadata(&target) {
            file.as_file()
                .set_permissions(stands.permissions())
                .map_err(&failed)?;
        }
        file.as_file().sync_all().map_err(&failed)?;
        Ok(Prepared { target, file })
    }

    fn replace(self) -> Result<(), NotChanged> {
        self.file
            .persist(&self.target)
            .map(drop)
            .map_err(|failed| cannot("replace", &self.target)(failed.error))
    }
}

fn slots_misshapen() -> String {
    format!("{SLOTS} is not a table")
}

fn with_limit(text: &str, limit: &Limit, value: u64) -> Result<String, String> {
    let mut document: DocumentMut = text
        .parse()
        .map_err(|error: toml_edit::TomlError| error.message().to_owned())?;
    let value = limit.written(value)?;
    match limit {
        Limit::MemoryReserve => {
            let comes_last = document.is_empty();
            put(document.as_table_mut(), MEMORY_RESERVE, value);
            if comes_last {
                let above = taken_from_the_end(&mut document);
                if let Some(mut key) = document.key_mut(MEMORY_RESERVE) {
                    key.leaf_decor_mut().set_prefix(above);
                }
            }
        }
        Limit::Slot(name) => {
            if !document.contains_key(SLOTS) {
                let above = taken_from_the_end(&mut document);
                let mut slots = toml_edit::Table::new();
                slots.decor_mut().set_prefix(above);
                document.insert(SLOTS, Item::Table(slots));
            }
            let slots = document
                .get_mut(SLOTS)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(slots_misshapen)?;
            put(slots, name, value);
        }
    }
    Ok(document.to_string())
}

fn taken_from_the_end(document: &mut DocumentMut) -> String {
    let mut text = document.trailing().as_str().unwrap_or_default().to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    document.set_trailing("");
    text
}

fn put(table: &mut dyn TableLike, key: &str, mut value: Value) {
    if let Some(Item::Value(held)) = table.get_mut(key) {
        *value.decor_mut() = held.decor().clone();
        *held = value;
    } else {
        table.insert(key, Item::Value(value));
    }
}

fn without_limit(text: &str, limit: &Limit) -> Result<String, String> {
    let unread = |error: toml_edit::TomlError| error.message().to_owned();
    let document = Document::parse(text).map_err(unread)?;
    let (table, key): (&dyn TableLike, &str) = match limit {
        Limit::MemoryReserve => (document.as_table(), MEMORY_RESERVE),
        Limit::Slot(name) => {
            let slots = document.get(SLOTS).ok_or_else(slots_misshapen)?;
            if slots.is_inline_table() {
                let mut document: DocumentMut = text.parse().map_err(unread)?;
                if let Some(slots) = document.get_mut(SLOTS).and_then(Item::as_inline_table_mut) {
                    slots.remove(name);
                }
                return Ok(document.to_string());
            }
            (slots.as_table_like().ok_or_else(slots_misshapen)?, name)
        }
    };
    let (starts, ends) = table
        .get_key_value(key)
        .and_then(|(key, item)| Some((key.span()?.start, item.span()?.end)))
        .ok_or_else(|| format!("no line of its own sets {limit}: take it out in an editor"))?;
    let line_starts = text[..starts].rfind('\n').map_or(0, |at| at + 1);
    let next_line = text[ends..]
        .find('\n')
        .map_or(text.len(), |at| ends + at + 1);
    let comment = text[ends..next_line].trim_start();
    Ok(format!(
        "{}{comment}{}",
        &text[..line_starts],
        &text[next_line..]
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use jiff::Timestamp;

    use super::{
        Change, Limit, NewLimit, NotChanged, change_limit, last_changes, with_limit, without_limit,
    };
    use crate::MachineLimits;

    fn slot(name: &str) -> Limit {
        Limit::Slot(name.to_owned())
    }

    fn change(path: &Path, limit: &Limit, to: Option<u64>) -> Result<Change, NotChanged> {
        let new = to.map_or(NewLimit::Unset, NewLimit::Lasting);
        change_limit(path, limit, new, ("owner", "a try"), Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn a_changed_limit_leaves_every_other_line_and_comment_where_it_was() {
        let heavy = slot("heavy");
        for (before, limit, value, after) in [
            (
                "# the desk machine\n\nmerge_check_cpu_weight = 300 # measured\nmemory_reserve = \"4G\"  # for the desktop\n\n# builds\n[slots]\ngpu = 1\nheavy = 2 # two fit\n# the end\n",
                &heavy,
                3,
                "# the desk machine\n\nmerge_check_cpu_weight = 300 # measured\nmemory_reserve = \"4G\"  # for the desktop\n\n# builds\n[slots]\ngpu = 1\nheavy = 3 # two fit\n# the end\n",
            ),
            (
                "memory_reserve = \"4G\"  # for the desktop\n",
                &Limit::MemoryReserve,
                512 << 20,
                "memory_reserve = \"512M\"  # for the desktop\n",
            ),
            (
                "# builds\n[slots]\nheavy = 2\n",
                &Limit::MemoryReserve,
                0,
                "memory_reserve = 0\n# builds\n[slots]\nheavy = 2\n",
            ),
            (
                "memory_reserve = \"4G\"\n# slots to come",
                &heavy,
                1,
                "memory_reserve = \"4G\"\n# slots to come\n[slots]\nheavy = 1\n",
            ),
            (
                "# the desk machine",
                &Limit::MemoryReserve,
                5 << 30,
                "# the desk machine\nmemory_reserve = \"5G\"\n",
            ),
            ("", &heavy, 1, "[slots]\nheavy = 1\n"),
            (
                "slots.gpu = 1 # one card\n",
                &heavy,
                1,
                "slots.gpu = 1 # one card\nslots.heavy = 1\n",
            ),
            (
                "slots = { heavy = 1, gpu = 1 } # both\n",
                &heavy,
                2,
                "slots = { heavy = 2, gpu = 1 } # both\n",
            ),
        ] {
            assert_eq!(with_limit(before, limit, value).unwrap(), after);
        }
    }

    #[test]
    fn a_limit_taken_out_leaves_the_comments_around_it() {
        for (before, limit, after) in [
            (
                "# the desk machine\nmemory_reserve = \"4G\"\n[slots]\n",
                Limit::MemoryReserve,
                "# the desk machine\n[slots]\n",
            ),
            (
                "[slots]\n# builds\n  heavy = 2  # two fit\ngpu = 1\n",
                slot("heavy"),
                "[slots]\n# builds\n# two fit\ngpu = 1\n",
            ),
            ("[slots]\nheavy = 2", slot("heavy"), "[slots]\n"),
            (
                "slots.heavy = 2\nslots.gpu = 1\n",
                slot("heavy"),
                "slots.gpu = 1\n",
            ),
            (
                "slots = { heavy = 1, gpu = 1 } # both\n",
                slot("gpu"),
                "slots = { heavy = 1} # both\n",
            ),
        ] {
            let left = without_limit(before, &limit).unwrap();
            assert_eq!(left, after);
            assert_eq!(limit.value_in(&MachineLimits::parse(&left).unwrap()), None);
        }
    }

    #[test]
    fn a_size_is_told_in_words_the_reader_takes_as_the_same_size() {
        let reserve = Limit::MemoryReserve;
        for (value, words) in [
            (0, "0"),
            (1 << 40, "1T"),
            (4 << 30, "4G"),
            (1536 << 20, "1536M"),
            (3 << 10, "3K"),
            (1_000_001, "1000001"),
        ] {
            assert_eq!(reserve.in_words(value), words);
            assert_eq!(reserve.parse_value(words), Ok(value));
        }
        assert_eq!(slot("heavy").in_words(1024), "1024");
    }

    #[test]
    fn changes_made_at_the_same_moment_all_hold_and_are_all_kept() {
        const AT_ONCE: u64 = 16;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf/machine.toml");
        let start = std::sync::Barrier::new(AT_ONCE as usize);
        std::thread::scope(|scope| {
            for number in 0..AT_ONCE {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    change(path, &slot(&format!("s{number}")), Some(number)).unwrap();
                });
            }
        });
        let limits = MachineLimits::read(&path, Timestamp::UNIX_EPOCH).unwrap();
        let kept = last_changes(&path).unwrap();
        for number in 0..AT_ONCE {
            let limit = slot(&format!("s{number}"));
            assert_eq!(limit.value_in(&limits), Some(number));
            assert_eq!(kept[&limit.to_string()].to, Some(number));
        }
    }

    #[test]
    fn a_file_wf_does_not_read_or_a_limit_it_would_not_leaves_everything_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machine.toml");
        for (stands, limit, to) in [
            ("[slot]\nheavy = 1\n", slot("heavy"), Some(2)),
            ("[slots]\nheavy = 1\n", slot("a,b"), Some(2)),
            (
                "[slots]\nheavy = 1\n",
                slot("heavy"),
                Some(u64::from(u32::MAX) + 1),
            ),
            ("[slots]\nheavy = 1\n", slot("gpu"), None),
        ] {
            std::fs::write(&path, stands).unwrap();
            change(&path, &limit, to).unwrap_err();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), stands);
            assert!(last_changes(&path).unwrap().is_empty());
        }
    }

    #[test]
    fn a_linked_file_stays_a_link_and_its_target_keeps_its_mode() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("kept-elsewhere.toml");
        std::fs::write(&target, "").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        let path = dir.path().join("machine.toml");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        change(&path, &slot("heavy"), Some(1)).unwrap();
        assert!(path.is_symlink());
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            "[slots]\nheavy = 1\n"
        );
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }
}
