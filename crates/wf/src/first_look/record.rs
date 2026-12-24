use std::collections::BTreeMap;
use std::ops::Bound;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use tracker::{Content, FirstLook, FoundChanged};

use super::ChangedBefore;
use super::content;
use super::work_tree::{Committed, Uncommitted, WorkTree};

pub struct Record<'a> {
    tree: &'a WorkTree,
    look: FirstLook,
    found: BTreeMap<Vec<u8>, Content>,
}

enum Holds<'a> {
    Itself(&'a Content),
    AFolderAround { is_the_path: bool },
    SomethingBelow,
    Nothing,
}

struct Now {
    uncommitted: Uncommitted,
    committed_since: BTreeMap<PathBuf, Vec<Committed>>,
    blobs: BTreeMap<PathBuf, String>,
}

fn as_a_folder(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    if !bytes.is_empty() {
        bytes.push(b'/');
    }
    bytes
}

impl Record<'_> {
    pub fn new(tree: &WorkTree, look: FirstLook, found: Vec<FoundChanged>) -> Record<'_> {
        Record {
            tree,
            look,
            found: found
                .into_iter()
                .map(|found| (found.path, found.content))
                .collect(),
        }
    }

    pub fn answers(&self, places: &[PathBuf]) -> anyhow::Result<Vec<ChangedBefore>> {
        let held: Vec<Holds<'_>> = places.iter().map(|place| self.holds(place)).collect();
        let is_in_doubt =
            |held: &Holds<'_>| matches!(held, Holds::Itself(_) | Holds::AFolderAround { .. });
        let in_doubt: Vec<(&PathBuf, &Holds<'_>)> = places
            .iter()
            .zip(&held)
            .filter(|(_, held)| is_in_doubt(held))
            .collect();
        let now = self.now(&in_doubt)?;
        places
            .iter()
            .zip(&held)
            .map(|(place, held)| match held {
                Holds::Itself(content) => self.since(place, content, &now),
                Holds::AFolderAround { is_the_path } => {
                    self.since_in_a_folder(place, *is_the_path, &now)
                }
                Holds::SomethingBelow => Ok(ChangedBefore::NotKnown),
                Holds::Nothing if self.look.may_miss_some => Ok(ChangedBefore::NotKnown),
                Holds::Nothing => Ok(ChangedBefore::No),
            })
            .collect()
    }

    fn holds(&self, place: &Path) -> Holds<'_> {
        if let Some(content) = self.found.get(place.as_os_str().as_bytes()) {
            return Holds::Itself(content);
        }
        let around = place
            .ancestors()
            .filter(|folder| !folder.as_os_str().is_empty())
            .find(|folder| self.found.contains_key(&as_a_folder(folder)));
        if let Some(folder) = around {
            return Holds::AFolderAround {
                is_the_path: folder == place,
            };
        }
        let folder = as_a_folder(place);
        let next = self
            .found
            .range::<[u8], _>((Bound::Included(folder.as_slice()), Bound::Unbounded))
            .next();
        match next {
            Some((path, _)) if path.starts_with(&folder) => Holds::SomethingBelow,
            _ => Holds::Nothing,
        }
    }

    fn now(&self, in_doubt: &[(&PathBuf, &Holds<'_>)]) -> anyhow::Result<Now> {
        let only = match in_doubt {
            [] => {
                return Ok(Now {
                    uncommitted: Uncommitted::default(),
                    committed_since: BTreeMap::new(),
                    blobs: BTreeMap::new(),
                });
            }
            [(place, _)] => Some(place.as_path()),
            _ => None,
        };
        let is_hashed = |held: &Holds<'_>| matches!(held, Holds::Itself(Content::Blob(_)));
        let is_kept_whole =
            |held: &Holds<'_>| is_hashed(held) || matches!(held, Holds::Itself(Content::Deleted));
        let hashed: Vec<&Path> = in_doubt
            .iter()
            .filter(|(_, held)| is_hashed(held))
            .map(|(place, _)| place.as_path())
            .collect();
        Ok(Now {
            uncommitted: self.tree.uncommitted(only)?,
            committed_since: if in_doubt.iter().any(|(_, held)| is_kept_whole(held)) {
                self.tree
                    .committed_since(self.look.head.as_deref(), self.look.looked_at, only)?
            } else {
                BTreeMap::new()
            },
            blobs: content::blobs_now(self.tree, &hashed)?,
        })
    }

    fn since(&self, place: &Path, found: &Content, now: &Now) -> anyhow::Result<ChangedBefore> {
        if !now.uncommitted.holds(place) || is_committed(place, found, now) {
            return Ok(ChangedBefore::No);
        }
        let file = self.tree.folder().join(place);
        let now_there = file.symlink_metadata().is_ok();
        let changed = match found {
            Content::Deleted => now_there,
            _ if !now_there => true,
            Content::Blob(blob) => now.blobs.get(place) != Some(blob),
            Content::NotHashed => content::is_changed_after(&file, self.look.looked_at)?,
        };
        Ok(if changed {
            ChangedBefore::AndSince
        } else {
            ChangedBefore::AndUntouchedSince
        })
    }

    fn since_in_a_folder(
        &self,
        place: &Path,
        is_the_folder: bool,
        now: &Now,
    ) -> anyhow::Result<ChangedBefore> {
        if !now.uncommitted.holds(place) {
            return Ok(ChangedBefore::No);
        }
        let file = self.tree.folder().join(place);
        let now_there = file.symlink_metadata().is_ok();
        if now_there && !content::is_changed_after(&file, self.look.looked_at)? {
            return Ok(ChangedBefore::AndUntouchedSince);
        }
        Ok(
            if is_the_folder || content::was_there_at(&file, self.look.looked_at) {
                ChangedBefore::AndSince
            } else {
                ChangedBefore::NotKnown
            },
        )
    }
}

fn is_committed(place: &Path, found: &Content, now: &Now) -> bool {
    let kept = match found {
        Content::Blob(blob) => Committed::Blob(blob.clone()),
        Content::Deleted => Committed::Deletion,
        Content::NotHashed => return false,
    };
    now.committed_since
        .get(place)
        .is_some_and(|committed| committed.contains(&kept))
}

pub fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
}
