use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use super::{
    Blob, Blobs, Contents, Copy, EXECUTABLE, SYMLINK, blobs, blobs_in, entry, git_mode, head_tree,
};
use crate::git::{Git, fields, path_of};

struct Now {
    head: BTreeMap<PathBuf, Blob>,
    index: BTreeMap<PathBuf, Blob>,
    unmerged: BTreeSet<PathBuf>,
    unstaged: BTreeSet<PathBuf>,
}

impl Now {
    fn of(top: &Path) -> anyhow::Result<Now> {
        let mut index = BTreeMap::new();
        let mut unmerged = BTreeSet::new();
        for line in fields(&Git::new(top, &["ls-files", "--stage", "-z"]).bytes()?) {
            let unread = || format!("cannot read {:?}", String::from_utf8_lossy(line));
            let tab = line.iter().position(|byte| *byte == b'\t');
            let (about, path) = line.split_at(tab.with_context(unread)?);
            let path = path_of(&path[1..]);
            let about = String::from_utf8_lossy(about);
            let parts: Vec<&str> = about.split(' ').collect();
            let [mode, object, stage] = parts[..] else {
                bail!(unread());
            };
            if stage == "0" {
                index.insert(
                    path,
                    Blob {
                        mode: mode.to_owned(),
                        object: object.to_owned(),
                    },
                );
            } else {
                unmerged.insert(path);
            }
        }
        let status = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=no",
            "--ignore-submodules=all",
        ];
        let unstaged = fields(&Git::new(top, &status).bytes()?)
            .filter(|entry| entry.get(1).is_some_and(|how| *how != b' '))
            .filter_map(|entry| entry.get(3..).map(path_of))
            .collect();
        Ok(Now {
            head: blobs_in(top, &head_tree(top)?)?,
            index,
            unmerged,
            unstaged,
        })
    }

    fn index_is_as_committed_or(&self, path: &Path, kept: Option<&Blob>) -> bool {
        let indexed = self.index.get(path);
        !self.unmerged.contains(path) && (indexed == self.head.get(path) || indexed == kept)
    }

    fn may_be_staged(&self, path: &Path, kept: &Blob) -> bool {
        let indexed_nowhere = !self.index.contains_key(path) && !self.unmerged.contains(path);
        indexed_nowhere || self.index_is_as_committed_or(path, Some(kept))
    }

    fn may_be_overwritten(&self, path: &Path, staged: Option<&Blob>) -> bool {
        self.index.contains_key(path)
            && !self.unstaged.contains(path)
            && self.index_is_as_committed_or(path, staged)
    }
}

enum There {
    Nothing,
    File,
    Blocked,
}

fn there(top: &Path, path: &Path) -> There {
    let folders = path
        .ancestors()
        .skip(1)
        .filter(|folder| !folder.as_os_str().is_empty());
    for folder in folders {
        if let Ok(metadata) = top.join(folder).symlink_metadata()
            && !metadata.is_dir()
        {
            return There::Blocked;
        }
    }
    match top.join(path).symlink_metadata() {
        Ok(metadata) if metadata.is_file() || metadata.is_symlink() => There::File,
        Ok(_) => There::Blocked,
        Err(_) => There::Nothing,
    }
}

pub fn restore(top: &Path, copy: &Copy, only: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let mut contents = Contents::of(top, &copy.id)?;
    for wanted in only {
        if !contents.paths().iter().any(|path| path.starts_with(wanted)) {
            bail!(
                "copy {} holds no {}: name a file or folder as kept list shows it, from the top of the checkout",
                copy.id,
                wanted.display()
            );
        }
    }
    let asked_for =
        |path: &PathBuf| only.is_empty() || only.iter().any(|wanted| path.starts_with(wanted));
    contents.files.retain(|path, _| asked_for(path));
    contents.staged.retain(|path, _| asked_for(path));

    let now = Now::of(top)?;
    let mut in_the_way = BTreeSet::new();
    let mut to_write = Vec::new();
    let mut to_compare = Vec::new();
    for path in contents.files.keys() {
        match there(top, path) {
            There::Nothing => to_write.push(path),
            There::File => to_compare.push(path.as_path()),
            There::Blocked => {
                in_the_way.insert(path);
            }
        }
    }
    let objects = blobs(top, &to_compare, Blobs::OnlyNamed)?;
    for (path, blob) in &contents.files {
        let Some(at) = to_compare.iter().position(|compared| compared == path) else {
            continue;
        };
        let mode = git_mode(&top.join(path).symlink_metadata()?);
        if objects[at] == blob.object && mode == blob.mode {
            continue;
        }
        if now.may_be_overwritten(path, contents.staged.get(path)) {
            to_write.push(path);
        } else {
            in_the_way.insert(path);
        }
    }
    let mut to_stage = Vec::new();
    for (path, blob) in &contents.staged {
        if now.index.get(path) == Some(blob) {
            continue;
        }
        if now.may_be_staged(path, blob) {
            entry(&mut to_stage, &blob.mode, &blob.object, "", path);
        } else {
            in_the_way.insert(path);
        }
    }
    if !in_the_way.is_empty() {
        let named: Vec<String> = in_the_way
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        bail!(
            "nothing was restored: {} changed since in {} and that is not committed. Commit or move it, or name only other paths after the ID",
            named.join(", "),
            top.display()
        );
    }

    let permissions = permissions(top, &contents)?;
    if !to_stage.is_empty() {
        Git::new(top, &["update-index", "-z", "--index-info"])
            .told(&to_stage)?
            .bytes()?;
    }
    for path in to_write {
        write(top, path, &contents.files[path], permissions.get(path))?;
    }
    let files: Vec<PathBuf> = contents
        .paths()
        .into_iter()
        .map(Path::to_path_buf)
        .collect();
    tracing::info!(
        name: "kept.restored",
        copy = copy.id,
        checkout = %top.display(),
        files = files.len(),
        "kept.restored"
    );
    Ok(files)
}

fn permissions(top: &Path, contents: &Contents) -> anyhow::Result<BTreeMap<PathBuf, u32>> {
    let Some(blob) = &contents.permissions else {
        return Ok(BTreeMap::new());
    };
    let answer = Git::new(top, &["cat-file", "blob", &blob.object]).bytes()?;
    fields(&answer)
        .map(|line| {
            let unread = || format!("cannot read {:?}", String::from_utf8_lossy(line));
            let space = line.iter().position(|byte| *byte == b' ');
            let (bits, path) = line.split_at(space.with_context(unread)?);
            let bits = u32::from_str_radix(&String::from_utf8_lossy(bits), 8);
            Ok((path_of(&path[1..]), bits.with_context(unread)?))
        })
        .collect()
}

fn write(top: &Path, path: &Path, blob: &Blob, permissions: Option<&u32>) -> anyhow::Result<()> {
    let whole = top.join(path);
    let cannot = || format!("cannot write {}", whole.display());
    let folder = whole.parent().unwrap_or(top);
    fs::create_dir_all(folder).with_context(cannot)?;
    let aside = tempfile::Builder::new()
        .prefix(".wf-kept-")
        .tempdir_in(folder)
        .with_context(cannot)?;
    let made = aside.path().join("file");
    let content = Git::new(top, &["cat-file", "blob", &blob.object]);
    if blob.mode == SYMLINK {
        let target = path_of(&content.bytes()?);
        std::os::unix::fs::symlink(target, &made).with_context(cannot)?;
    } else {
        content.answers_into(File::create(&made).with_context(cannot)?)?;
        let usual = if blob.mode == EXECUTABLE {
            0o755
        } else {
            0o644
        };
        let bits = permissions.copied().unwrap_or(usual);
        fs::set_permissions(&made, Permissions::from_mode(bits)).with_context(cannot)?;
    }
    fs::rename(&made, &whole).with_context(cannot)
}
