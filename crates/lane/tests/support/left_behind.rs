use std::collections::BTreeMap;
use std::fs::Metadata;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use rusqlite::types::ValueRef;
use test_services::Scripted;

use super::Harness;

const REBUILT_BY_EVERY_RESTART: &str = "state/state.db-shm";
const READ_BY_NO_RESTART: [&str; 2] = ["gh/calls", "gh/known"];

const LONGER_THAN_A_TICK_OF_FILE_TIMES: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, PartialEq)]
struct Stamp {
    inode: u64,
    len: u64,
    written: SystemTime,
    changed: SystemTime,
}

impl Stamp {
    fn of(found: &Metadata) -> Stamp {
        let since_epoch = Duration::new(
            found.ctime().try_into().unwrap(),
            found.ctime_nsec().try_into().unwrap(),
        );
        Stamp {
            inode: found.ino(),
            len: found.len(),
            written: found.modified().unwrap(),
            changed: SystemTime::UNIX_EPOCH + since_epoch,
        }
    }

    fn any_later_write_shows(&self) -> bool {
        self.changed
            .elapsed()
            .is_ok_and(|age| age > LONGER_THAN_A_TICK_OF_FILE_TIMES)
    }
}

#[derive(Debug, Clone)]
struct File {
    mode: u32,
    content: Rc<[u8]>,
    stamp: Stamp,
    any_later_write_shows: bool,
}

impl File {
    fn read(path: &Path, found: &Metadata, before: Option<&Entry>) -> File {
        let stamp = Stamp::of(found);
        let any_later_write_shows = stamp.any_later_write_shows();
        let before = match before {
            Some(Entry::File(file)) => Some(file),
            _ => None,
        };
        let content = match before {
            Some(file) if file.any_later_write_shows && file.stamp == stamp => file.content.clone(),
            _ => {
                let content = std::fs::read(path).unwrap();
                match before {
                    Some(file) if *file.content == *content => file.content.clone(),
                    _ => Rc::from(content),
                }
            }
        };
        File {
            mode: found.permissions().mode(),
            content,
            stamp,
            any_later_write_shows,
        }
    }
}

impl PartialEq for File {
    fn eq(&self, other: &File) -> bool {
        self.mode == other.mode
            && (Rc::ptr_eq(&self.content, &other.content) || self.content == other.content)
    }
}

#[derive(Debug, PartialEq)]
enum Entry {
    Folder,
    File(File),
    Link(PathBuf),
}

type Entries = BTreeMap<PathBuf, Entry>;

pub struct LeftBehind {
    entries: Entries,
    jobs: String,
    now: Timestamp,
    awake: SignedDuration,
}

impl LeftBehind {
    pub fn by_a_crash_now(
        dir: &Path,
        os: &Scripted,
        clock: &VirtualClock,
        before: Option<&LeftBehind>,
    ) -> LeftBehind {
        let mut entries = Entries::new();
        keep_entries(dir, dir, before.map(|before| &before.entries), &mut entries);
        LeftBehind {
            entries,
            jobs: format!("{os:?}"),
            now: clock.now(),
            awake: clock.awake(),
        }
    }

    pub fn differences(&self, other: &LeftBehind) -> Vec<String> {
        let paths = self.entries.keys().chain(other.entries.keys());
        let mut differ: Vec<String> = paths
            .filter(|path| {
                !READ_BY_NO_RESTART
                    .iter()
                    .any(|left_out| path.starts_with(left_out))
            })
            .filter(|path| self.entries.get(*path) != other.entries.get(*path))
            .map(|path| path.display().to_string())
            .collect();
        differ.sort_unstable();
        differ.dedup();
        if self.jobs != other.jobs {
            differ.push(String::from("the scripted jobs"));
        }
        if (self.now, self.awake) != (other.now, other.awake) {
            differ.push(String::from("the clock"));
        }
        differ
    }

    pub fn put_back(&self, dir: &Path) {
        let mut there = Entries::new();
        keep_entries(dir, dir, Some(&self.entries), &mut there);
        let _ = std::fs::remove_file(dir.join(REBUILT_BY_EVERY_RESTART));
        for (name, found) in there.iter().rev() {
            if self.entries.get(name) == Some(found) {
                continue;
            }
            match found {
                Entry::Folder => std::fs::remove_dir(dir.join(name)).unwrap(),
                Entry::File(_) | Entry::Link(_) => std::fs::remove_file(dir.join(name)).unwrap(),
            }
        }
        for (name, saved) in &self.entries {
            let path = dir.join(name);
            let found = there.get(name).filter(|found| *found == saved);
            match (saved, found) {
                (Entry::File(saved), Some(Entry::File(found)))
                    if saved.stamp.written != found.stamp.written =>
                {
                    dates(&path, saved.stamp.written);
                }
                (_, Some(_)) => {}
                (Entry::Folder, None) => std::fs::create_dir(&path).unwrap(),
                (Entry::Link(to), None) => std::os::unix::fs::symlink(to, &path).unwrap(),
                (Entry::File(file), None) => writes(&path, file),
            }
        }
    }
}

fn writes(path: &Path, file: &File) {
    let mode = file.mode & 0o7777;
    if mode & 0o111 == 0 {
        std::fs::write(path, &file.content).unwrap();
        dates(path, file.stamp.written);
        std::fs::set_permissions(path, PermissionsExt::from_mode(mode)).unwrap();
    } else {
        os::write_program_with_mode(path, &file.content, mode).unwrap();
        dates(path, file.stamp.written);
    }
}

fn dates(path: &Path, written: SystemTime) {
    std::fs::File::open(path)
        .unwrap()
        .set_modified(written)
        .unwrap();
}

fn keep_entries(root: &Path, dir: &Path, before: Option<&Entries>, entries: &mut Entries) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.strip_prefix(root).unwrap().to_owned();
        if name == *REBUILT_BY_EVERY_RESTART {
            continue;
        }
        let found = std::fs::symlink_metadata(&path).unwrap();
        let entry = if found.is_dir() {
            keep_entries(root, &path, before, entries);
            Entry::Folder
        } else if found.is_symlink() {
            Entry::Link(std::fs::read_link(&path).unwrap())
        } else {
            let before = before.and_then(|before| before.get(&name));
            Entry::File(File::read(&path, &found, before))
        };
        entries.insert(name, entry);
    }
}

pub fn read_by_a_restart(harness: &Harness) -> BTreeMap<String, String> {
    let mut entries = Entries::new();
    keep_entries(harness.dir.path(), harness.dir.path(), None, &mut entries);
    let mut read: BTreeMap<String, String> = entries
        .iter()
        .filter(|(name, _)| {
            !name.to_string_lossy().starts_with("state/state.db") && !name.ends_with("index")
        })
        .filter(|(name, _)| !name.components().any(|part| part.as_os_str() == "objects"))
        .map(|(name, entry)| {
            let found = match entry {
                Entry::File(file) => same_in_every_run(&String::from_utf8_lossy(&file.content)),
                other => format!("{other:?}"),
            };
            (same_in_every_run(&name.to_string_lossy()), found)
        })
        .collect();
    let sql = harness.sql();
    let tables: Vec<String> = sql
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for table in tables {
        let mut rows = sql.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = rows.column_count();
        let rows: Vec<String> = rows
            .query_map([], |row| {
                (0..columns)
                    .map(|column| row.get_ref(column).map(|value| said(value)))
                    .collect::<Result<Vec<_>, _>>()
            })
            .unwrap()
            .map(|row| same_in_every_run(&row.unwrap().join(" | ")))
            .collect();
        read.insert(format!("the rows of {table}"), rows.join("\n"));
    }
    let jobs = same_in_every_run(&format!("{:?}", harness.os));
    read.insert(String::from("the scripted jobs"), jobs);
    let clock = (harness.clock.now(), harness.clock.awake());
    read.insert(String::from("the clock"), format!("{clock:?}"));
    read
}

fn said(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Text(text) => String::from_utf8_lossy(text).into_owned(),
        other => format!("{other:?}"),
    }
}

fn same_in_every_run(text: &str) -> String {
    let in_an_id = |letter: char| letter.is_ascii_hexdigit() || letter == '-';
    let mut same = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(in_an_id) {
        let (before, from) = rest.split_at(start);
        let end = from.find(|letter| !in_an_id(letter)).unwrap_or(from.len());
        let (word, after) = from.split_at(end);
        let is_a_commit = word.len() == 40;
        let is_a_session = word.len() == 36 && word.matches('-').count() == 4;
        let is_a_wall_time = word.len() == 10 && word.bytes().all(|digit| digit.is_ascii_digit());
        same.push_str(before);
        same.push_str(if is_a_commit || is_a_session || is_a_wall_time {
            "<of this run>"
        } else {
            word
        });
        rest = after;
    }
    same.push_str(rest);
    same
}
