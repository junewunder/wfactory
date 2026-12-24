use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use lane::{Clock, VirtualClock};
use os::Scripted;

const READ_BY_NO_RESTART: [&str; 2] = ["state/state.db-shm", "gh/calls"];

#[derive(PartialEq, Eq)]
enum Entry {
    Folder,
    File { mode: u32, content: Vec<u8> },
    Link(PathBuf),
}

#[derive(PartialEq, Eq)]
pub struct LeftBehind {
    entries: BTreeMap<PathBuf, Entry>,
    jobs: String,
    now: Timestamp,
    awake: SignedDuration,
}

impl LeftBehind {
    pub fn by_a_crash_now(dir: &Path, os: &Scripted, clock: &VirtualClock) -> LeftBehind {
        let mut entries = BTreeMap::new();
        keep_entries(dir, dir, &mut entries);
        LeftBehind {
            entries,
            jobs: format!("{os:?}"),
            now: clock.now(),
            awake: clock.awake(),
        }
    }
}

fn keep_entries(root: &Path, dir: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.strip_prefix(root).unwrap().to_owned();
        if READ_BY_NO_RESTART.iter().any(|left_out| name == **left_out) {
            continue;
        }
        let found = std::fs::symlink_metadata(&path).unwrap();
        let entry = if found.is_dir() {
            keep_entries(root, &path, entries);
            Entry::Folder
        } else if found.is_symlink() {
            Entry::Link(std::fs::read_link(&path).unwrap())
        } else {
            Entry::File {
                mode: found.permissions().mode(),
                content: std::fs::read(&path).unwrap(),
            }
        };
        entries.insert(name, entry);
    }
}
