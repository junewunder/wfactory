use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::on_disk::{Seen, hash_of, look_at};

const GIT: &str = ".git";
const KIND_BITS: u32 = 0o170_000;
const LINK: u32 = 0o120_000;
const RUNS_FOR_ITS_OWNER: u32 = 0o100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum There {
    Nothing,
    Repository,
    File { sha256: String, mode: u32 },
}

impl There {
    pub fn at(top: &Path, path: &Path) -> anyhow::Result<There> {
        if is_below_a_link(top, path)? {
            return Ok(There::Nothing);
        }
        let file = top.join(path);
        let Some(there) = look_at(&file)? else {
            return Ok(There::Nothing);
        };
        if there.is_dir() {
            let is_a_repository = file.join(GIT).exists();
            return Ok(if is_a_repository {
                There::Repository
            } else {
                There::Nothing
            });
        }
        let sha256 =
            hash_of(&file, &there).with_context(|| format!("cannot read {}", file.display()))?;
        Ok(There::File {
            sha256,
            mode: Seen::of(&there).mode,
        })
    }

    pub fn is_a_link(&self) -> bool {
        matches!(self, There::File { mode, .. } if mode & KIND_BITS == LINK)
    }

    pub fn is_the_same_to_git(&self, other: &There) -> bool {
        match (self, other) {
            (
                There::File { sha256, mode },
                There::File {
                    sha256: other,
                    mode: other_mode,
                },
            ) => sha256 == other && as_git_keeps(*mode) == as_git_keeps(*other_mode),
            (one, other) => one == other,
        }
    }
}

fn as_git_keeps(mode: u32) -> u32 {
    match mode & KIND_BITS {
        LINK => LINK,
        kind => kind | mode & RUNS_FOR_ITS_OWNER,
    }
}

pub fn as_git_writes(mode: u32) -> &'static str {
    match as_git_keeps(mode) {
        LINK => "120000",
        kept if kept & RUNS_FOR_ITS_OWNER != 0 => "100755",
        _ => "100644",
    }
}

pub fn is_below_a_link(top: &Path, path: &Path) -> anyhow::Result<bool> {
    for folder in path.ancestors().skip(1) {
        if look_at(&top.join(folder))?.is_some_and(|there| there.is_symlink()) {
            return Ok(true);
        }
    }
    Ok(false)
}
