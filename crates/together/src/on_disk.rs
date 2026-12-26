use std::fs::{File, Metadata};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::note::Content;

pub const NANOS_IN_A_SECOND: i64 = 1_000_000_000;
const READ_AT_ONCE: usize = 1 << 16;
const NOT_SETTLED: i64 = 0;
const OPENS_AT_MOST_FILES: usize = 2_000;
const OPENS_AT_MOST_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub changed_at: i64,
    inode: u64,
    pub size: u64,
    pub mode: u32,
}

pub struct Budget {
    files: usize,
    bytes: u64,
    pub opened: usize,
}

pub fn changed_at(there: &Metadata) -> i64 {
    there.ctime() * NANOS_IN_A_SECOND + there.ctime_nsec()
}

pub fn look_at(path: &Path) -> anyhow::Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        there => there
            .map(Some)
            .with_context(|| format!("cannot look at {}", path.display())),
    }
}

impl Seen {
    pub fn of(there: &Metadata) -> Seen {
        Seen {
            changed_at: changed_at(there),
            inode: there.ino(),
            size: there.size(),
            mode: there.mode(),
        }
    }

    pub fn trusted_before(self, look_began: i64) -> Seen {
        let may_change_with_the_same_time = self.changed_at >= look_began;
        Seen {
            changed_at: if may_change_with_the_same_time {
                NOT_SETTLED
            } else {
                self.changed_at
            },
            ..self
        }
    }
}

impl Budget {
    pub fn of_one_look() -> Budget {
        Budget {
            files: OPENS_AT_MOST_FILES,
            bytes: OPENS_AT_MOST_BYTES,
            opened: 0,
        }
    }

    pub fn hash(&mut self, path: &Path, there: &Metadata) -> Option<String> {
        if there.is_symlink() {
            return hash_of(path, there);
        }
        if !there.is_file() || self.files == 0 || there.len() > self.bytes {
            return None;
        }
        self.files -= 1;
        self.bytes -= there.len();
        self.opened += 1;
        hash_of(path, there)
    }
}

pub fn hash_of(path: &Path, there: &Metadata) -> Option<String> {
    let mut digest = Sha256::new();
    if there.is_symlink() {
        digest.update(std::fs::read_link(path).ok()?.as_os_str().as_bytes());
    } else if there.is_file() {
        let mut file = File::open(path).ok()?;
        let mut buffer = vec![0; READ_AT_ONCE];
        loop {
            match file.read(&mut buffer).ok()? {
                0 => break,
                read => digest.update(&buffer[..read]),
            }
        }
    } else {
        return None;
    }
    Some(format!("{:x}", digest.finalize()))
}

pub fn content_of_bytes(bytes: &[u8]) -> Content {
    Content::Sha256(format!("{:x}", Sha256::digest(bytes)))
}

pub fn content_of(path: &Path) -> anyhow::Result<Content> {
    Ok(match look_at(path)? {
        None => Content::Deleted,
        Some(there) => hash_of(path, &there).map_or(Content::NotRead, Content::Sha256),
    })
}
