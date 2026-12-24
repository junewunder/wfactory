use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::first_look::WorkTree;

use crate::git::Baseline;
use crate::on_disk::{changed_at, look_at};
use crate::path_text::AnyPath;

const INDEX: &str = "index";
const CONFIG: &str = "config";
const NAMES_ANOTHER_HASH: &str = "objectformat";
const SIGNATURE: &[u8] = b"DIRC";
const HEADER_BYTES: usize = 12;
const FLAGS_AT: usize = 60;
const NAME_AT: usize = 62;
const HAS_MORE_FLAGS: u8 = 0x40;
const MORE_FLAGS_BYTES: usize = 2;
const PADDED_TO: usize = 8;
const NAMES_CUT_SHORT: u32 = 4;
const EXTENSION_HEAD_BYTES: usize = 8;
const REST_IS_IN_ANOTHER_FILE: &[u8] = b"link";
const CHECKSUM_BYTES: usize = 20;

struct Folders<'a> {
    top: &'a Path,
    since: Option<i64>,
    may_miss_one: HashMap<Vec<u8>, bool>,
}

impl Folders<'_> {
    fn is_missing(&mut self, path: &[u8]) -> bool {
        let folder = path
            .iter()
            .rposition(|byte| *byte == b'/')
            .map_or(&[][..], |at| &path[..at]);
        let may_miss_one = match self.may_miss_one.get(folder) {
            Some(known) => *known,
            None => {
                let there = look_at(&self.top.join(OsStr::from_bytes(folder)));
                let may_miss_one = match (there, self.since) {
                    (Ok(Some(there)), Some(since)) => changed_at(&there) >= since,
                    _ => true,
                };
                self.may_miss_one.insert(folder.to_vec(), may_miss_one);
                may_miss_one
            }
        };
        may_miss_one && matches!(look_at(&self.top.join(OsStr::from_bytes(path))), Ok(None))
    }
}

pub fn gone(tree: &WorkTree, known: Option<&Baseline>) -> anyhow::Result<Option<Vec<AnyPath>>> {
    let mut folders = Folders {
        top: tree.folder(),
        since: known.map(|known| known.at),
        may_miss_one: HashMap::new(),
    };
    let mut gone = Vec::new();
    for file in known.iter().flat_map(|known| &known.files) {
        if file.seen.is_some() && folders.is_missing(file.path.0.as_os_str().as_bytes()) {
            gone.push(file.path.clone());
        }
    }
    let path = tree.git_folder()?.join(INDEX);
    let index = match std::fs::read(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Some(gone)),
        read => read.with_context(|| format!("cannot read {}", path.display()))?,
    };
    let config = std::fs::read_to_string(Path::new(&tree.repository).join(CONFIG));
    if config.is_ok_and(|text| text.to_ascii_lowercase().contains(NAMES_ANOTHER_HASH)) {
        return Ok(None);
    }
    let all_read = each_path(&index, |path| {
        if folders.is_missing(path) {
            gone.push(AnyPath(PathBuf::from(OsStr::from_bytes(path))));
        }
    });
    Ok(all_read.map(|()| gone))
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes(four.try_into().ok()?))
}

fn each_path(index: &[u8], mut take: impl FnMut(&[u8])) -> Option<()> {
    if !index.starts_with(SIGNATURE) {
        return None;
    }
    let version = number(index, SIGNATURE.len())?;
    let count = number(index, 2 * SIGNATURE.len())?;
    if !(2..=NAMES_CUT_SHORT).contains(&version) {
        return None;
    }
    let mut at = HEADER_BYTES;
    let mut path = Vec::new();
    for _ in 0..count {
        let more = index.get(at + FLAGS_AT)? & HAS_MORE_FLAGS != 0;
        let mut name = at + NAME_AT + if more { MORE_FLAGS_BYTES } else { 0 };
        if version == NAMES_CUT_SHORT {
            let dropped = cut_from_the_last(index, &mut name)?;
            path.truncate(path.len().checked_sub(dropped)?);
        } else {
            path.clear();
        }
        let rest = index.get(name..)?;
        let length = rest.iter().position(|byte| *byte == 0)?;
        path.extend_from_slice(&rest[..length]);
        take(&path);
        let end = name + length;
        at = if version == NAMES_CUT_SHORT {
            end + 1
        } else {
            at + (end - at + PADDED_TO) / PADDED_TO * PADDED_TO
        };
    }
    while at + EXTENSION_HEAD_BYTES + CHECKSUM_BYTES <= index.len() {
        if index.get(at..)?.starts_with(REST_IS_IN_ANOTHER_FILE) {
            return None;
        }
        let length = number(index, at + SIGNATURE.len())?;
        at += EXTENSION_HEAD_BYTES + usize::try_from(length).ok()?;
    }
    Some(())
}

fn cut_from_the_last(index: &[u8], at: &mut usize) -> Option<usize> {
    let mut byte = *index.get(*at)?;
    *at += 1;
    let mut value = usize::from(byte & 0x7f);
    while byte & 0x80 != 0 {
        byte = *index.get(*at)?;
        *at += 1;
        value = ((value + 1) << 7) | usize::from(byte & 0x7f);
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::each_path;

    fn git(folder: &Path, args: &[&str]) -> Vec<u8> {
        let ran = Command::new("git")
            .current_dir(folder)
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        ran.stdout
    }

    fn paths_in(folder: &Path) -> Option<Vec<Vec<u8>>> {
        let index = std::fs::read(folder.join(".git/index")).unwrap();
        let mut paths = Vec::new();
        each_path(&index, |path| paths.push(path.to_vec())).map(|()| paths)
    }

    #[test]
    fn every_version_of_the_index_names_what_git_lists() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        git(folder, &["init", "-q"]);
        for nth in 0..300 {
            let file = folder.join(format!("{}/{nth}/file", "long".repeat(nth % 60 + 1)));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "text").unwrap();
        }
        git(folder, &["add", "."]);
        let listed = git(folder, &["ls-files", "-z"]);
        let listed: Vec<Vec<u8>> = listed
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(<[u8]>::to_vec)
            .collect();
        for version in ["2", "4"] {
            git(folder, &["update-index", "--index-version", version]);
            assert_eq!(paths_in(folder), Some(listed.clone()), "version {version}");
        }
        git(folder, &["update-index", "--split-index"]);
        assert_eq!(paths_in(folder), None);
    }
}
