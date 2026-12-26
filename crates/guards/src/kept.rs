mod branches;
mod command;
mod restore;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::git::{Git, fields, path_of};

pub use branches::restore_branches;
pub use command::register;
pub use restore::restore;

pub const REFS: &str = "refs/wf/kept/";
pub const KEPT_FOR: SignedDuration = SignedDuration::from_hours(14 * 24);

const COMMAND: &str = "kept";
const TREE_OF_HEAD: &str = "HEAD^{tree}";
const FILES: &str = "files/";
const STAGED: &str = "staged/";
const PERMISSIONS: &str = "permissions";
const ID_LENGTH: usize = 12;
const SUBJECT: &str = "Work wf kept before a git command discarded it";
const REGULAR: &str = "100644";
const EXECUTABLE: &str = "100755";
const SYMLINK: &str = "120000";
const GITLINK: &str = "160000";
const PERMISSION_BITS: u32 = 0o777;
const EXECUTABLE_BIT: u32 = 0o100;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    pub checkout: String,
    pub session: String,
    pub command: String,
    pub not_kept: Vec<String>,
    #[serde(default)]
    pub commits: usize,
    #[serde(default)]
    pub branches: Vec<Branch>,
    #[serde(default)]
    pub made_again_with: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Copy {
    pub id: String,
    pub at: Timestamp,
    #[serde(flatten)]
    pub before: Before,
    #[serde(serialize_with = "named")]
    pub files: Vec<PathBuf>,
}

fn named<S: serde::Serializer>(files: &[PathBuf], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(files.iter().map(|file| file.to_string_lossy()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Blob {
    mode: String,
    object: String,
}

pub fn keep(
    top: &Path,
    files: &BTreeSet<PathBuf>,
    tips: &[String],
    mut before: Before,
    now: Timestamp,
) -> anyhow::Result<Option<Copy>> {
    let in_a_repository = files.iter().filter_map(|file| git_folder_around(file));
    let repositories: BTreeSet<PathBuf> = in_a_repository.collect();
    let mut wanted: BTreeMap<&Path, Metadata> = BTreeMap::new();
    for file in files {
        if git_folder_around(file).is_none()
            && let Ok(metadata) = top.join(file).symlink_metadata()
            && (metadata.is_file() || metadata.is_symlink())
        {
            wanted.insert(file, metadata);
        }
    }
    let mut staged = if files.is_empty() {
        BTreeMap::new()
    } else {
        staged(top)?
    };
    staged.retain(|path, _| files.contains(path));
    if wanted.is_empty() && staged.is_empty() && tips.is_empty() {
        return Ok(None);
    }
    let named = repositories
        .iter()
        .map(|folder| format!("{}/", folder.display()));
    before.not_kept.extend(named);

    let mut permissions = Vec::new();
    for (path, metadata) in &wanted {
        if metadata.is_file() {
            let bits = metadata.permissions().mode() & PERMISSION_BITS;
            permissions.extend(format!("{bits:o} ").into_bytes());
            permissions.extend(path.as_os_str().as_bytes());
            permissions.push(0);
        }
    }
    let aside = tempfile::tempdir().context("cannot make a folder for a temporary index")?;
    let beside_the_index = aside.path().join(PERMISSIONS);
    std::fs::write(&beside_the_index, &permissions)?;
    let paths: Vec<&Path> = wanted.keys().copied().collect();
    let with_the_permissions = [&paths[..], &[&beside_the_index]].concat();
    let mut objects = blobs(top, &with_the_permissions, Blobs::Written)?;
    let permissions = objects
        .pop()
        .context("git named no object for the permissions")?;
    let mut entries = Vec::new();
    for (path, object) in paths.iter().zip(objects) {
        entry(&mut entries, git_mode(&wanted[path]), &object, FILES, path);
    }
    for (path, blob) in &staged {
        entry(&mut entries, &blob.mode, &blob.object, STAGED, path);
    }
    entry(
        &mut entries,
        REGULAR,
        &permissions,
        "",
        Path::new(PERMISSIONS),
    );

    let index = aside.path().join("index");
    let on_the_temporary_index = |args: &[&str]| Git::new(top, args).env("GIT_INDEX_FILE", &index);
    on_the_temporary_index(&["update-index", "-z", "--index-info"])
        .told(&entries)?
        .bytes()?;
    let tree = on_the_temporary_index(&["write-tree"]).text()?;
    let message = format!("{SUBJECT}\n\n{}\n", serde_json::to_string(&before)?);
    let date = format!("@{} +0000", now.as_second());
    let mut makes_the_commit = vec!["commit-tree", &tree, "-F", "-"];
    for tip in tips {
        makes_the_commit.extend(["-p", tip]);
    }
    let commit = Git::new(top, &makes_the_commit)
        .env("GIT_AUTHOR_NAME", "wf")
        .env("GIT_AUTHOR_EMAIL", "wf@localhost")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_NAME", "wf")
        .env("GIT_COMMITTER_EMAIL", "wf@localhost")
        .env("GIT_COMMITTER_DATE", &date)
        .told(message.as_bytes())?
        .text()?;
    let id = commit.get(..ID_LENGTH).unwrap_or(&commit).to_owned();
    Git::new(top, &["update-ref", &format!("{REFS}{id}"), &commit]).bytes()?;
    let kept: BTreeSet<&Path> = paths
        .into_iter()
        .chain(staged.keys().map(PathBuf::as_path))
        .collect();
    Ok(Some(Copy {
        id,
        at: now,
        before,
        files: kept.into_iter().map(Path::to_path_buf).collect(),
    }))
}

fn git_folder_around(file: &Path) -> Option<PathBuf> {
    let mut folder = PathBuf::new();
    for part in file.components() {
        folder.push(part);
        if matches!(part, Component::Normal(name) if name.eq_ignore_ascii_case(".git")) {
            return Some(folder);
        }
    }
    None
}

fn entry(entries: &mut Vec<u8>, mode: &str, object: &str, under: &str, path: &Path) {
    entries.extend(format!("{mode} {object} 0\t{under}").into_bytes());
    entries.extend(path.as_os_str().as_bytes());
    entries.push(0);
}

fn git_mode(metadata: &Metadata) -> &'static str {
    if metadata.is_symlink() {
        SYMLINK
    } else if metadata.permissions().mode() & EXECUTABLE_BIT != 0 {
        EXECUTABLE
    } else {
        REGULAR
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blobs {
    Written,
    OnlyNamed,
}

fn blobs(top: &Path, paths: &[&Path], blobs: Blobs) -> anyhow::Result<Vec<String>> {
    let hash = |args: &[&'static str]| {
        let mut all = vec!["hash-object"];
        if blobs == Blobs::Written {
            all.push("-w");
        }
        all.extend(args);
        Git::new(top, &all)
    };
    let fits_a_line = |path: &Path| {
        let name = path.as_os_str().as_bytes();
        !name.contains(&b'\n') && !name.starts_with(b"\"") && !top.join(path).is_symlink()
    };
    let mut lines = Vec::new();
    for path in paths.iter().filter(|path| fits_a_line(path)) {
        lines.extend(path.as_os_str().as_bytes());
        lines.push(b'\n');
    }
    let answer = if lines.is_empty() {
        String::new()
    } else {
        hash(&["--no-filters", "--stdin-paths"])
            .told(&lines)?
            .text()?
    };
    let mut in_one_go = answer.lines();
    paths
        .iter()
        .map(|path| {
            let whole = top.join(path);
            if fits_a_line(path) {
                in_one_go
                    .next()
                    .map(str::to_owned)
                    .with_context(|| format!("git named no object for {}", whole.display()))
            } else if whole.is_symlink() {
                let target = whole.read_link()?;
                hash(&["--stdin"])
                    .told(target.as_os_str().as_bytes())?
                    .text()
            } else {
                hash(&["--no-filters"]).path(path).text()
            }
        })
        .collect()
}

fn head_tree(top: &Path) -> anyhow::Result<String> {
    let head = Git::new(top, &["rev-parse", "--verify", "--quiet", TREE_OF_HEAD])
        .bytes_or_none_at_exit_1()?;
    match head {
        Some(tree) => Ok(String::from_utf8_lossy(&tree).trim().to_owned()),
        None => Git::new(top, &["hash-object", "-w", "-t", "tree", "--stdin"]).text(),
    }
}

fn staged(top: &Path) -> anyhow::Result<BTreeMap<PathBuf, Blob>> {
    let differs_from = |tree: &str| {
        let args = [
            "diff-index",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--ignore-submodules=all",
            "-z",
            tree,
            "--",
        ];
        Git::new(top, &args).bytes()
    };
    let answer = match differs_from(TREE_OF_HEAD) {
        Ok(answer) => answer,
        Err(_) => differs_from(&head_tree(top)?)?,
    };
    let mut staged = BTreeMap::new();
    let mut fields = fields(&answer);
    while let (Some(how), Some(path)) = (fields.next(), fields.next()) {
        let how = String::from_utf8_lossy(how);
        let parts: Vec<&str> = how.split(' ').collect();
        let [_, mode, _, object, kind] = parts[..] else {
            bail!("cannot read git's change {how:?}");
        };
        if !matches!(kind, "D" | "U") && mode != GITLINK {
            staged.insert(
                path_of(path),
                Blob {
                    mode: mode.to_owned(),
                    object: object.to_owned(),
                },
            );
        }
    }
    Ok(staged)
}

fn blobs_in(top: &Path, tree: &str) -> anyhow::Result<BTreeMap<PathBuf, Blob>> {
    let answer = Git::new(top, &["ls-tree", "-r", "-z", "--full-tree", tree]).bytes()?;
    fields(&answer)
        .map(|line| {
            let unread = || format!("cannot read {:?}", String::from_utf8_lossy(line));
            let tab = line.iter().position(|byte| *byte == b'\t');
            let (about, path) = line.split_at(tab.with_context(unread)?);
            let about = String::from_utf8_lossy(about);
            let mut about = about.split(' ');
            let (mode, object) = about.next().zip(about.nth(1)).with_context(unread)?;
            let blob = Blob {
                mode: mode.to_owned(),
                object: object.to_owned(),
            };
            Ok((path_of(&path[1..]), blob))
        })
        .collect()
}

struct Contents {
    files: BTreeMap<PathBuf, Blob>,
    staged: BTreeMap<PathBuf, Blob>,
    permissions: Option<Blob>,
}

impl Contents {
    fn of(top: &Path, id: &str) -> anyhow::Result<Contents> {
        let mut contents = Contents {
            files: BTreeMap::new(),
            staged: BTreeMap::new(),
            permissions: None,
        };
        for (path, blob) in blobs_in(top, &format!("{REFS}{id}"))? {
            if let Ok(file) = path.strip_prefix(FILES) {
                contents.files.insert(file.to_owned(), blob);
            } else if let Ok(file) = path.strip_prefix(STAGED) {
                contents.staged.insert(file.to_owned(), blob);
            } else if path == Path::new(PERMISSIONS) {
                contents.permissions = Some(blob);
            }
        }
        Ok(contents)
    }

    fn paths(&self) -> BTreeSet<&Path> {
        let both = self.files.keys().chain(self.staged.keys());
        both.map(PathBuf::as_path).collect()
    }
}

pub fn list(top: &Path) -> anyhow::Result<Vec<Copy>> {
    let format = "--format=%(refname)%00%(committerdate:unix)%00%(contents:body)%00";
    let answer = Git::new(top, &["for-each-ref", format, REFS]).bytes()?;
    let answer = String::from_utf8_lossy(&answer);
    let mut fields = answer.split('\0').map(str::trim);
    let mut copies = Vec::new();
    while let (Some(name), Some(at), Some(before)) = (fields.next(), fields.next(), fields.next()) {
        let id = name.strip_prefix(REFS).unwrap_or(name).to_owned();
        let unread = || format!("cannot read what {name} holds");
        let files = Contents::of(top, &id)?;
        copies.push(Copy {
            at: Timestamp::from_second(at.parse().with_context(unread)?)?,
            before: serde_json::from_str(before).with_context(unread)?,
            files: files.paths().into_iter().map(Path::to_path_buf).collect(),
            id,
        });
    }
    copies.sort_by(|one, other| (one.at, &one.id).cmp(&(other.at, &other.id)));
    Ok(copies)
}

pub fn drop_old(top: &Path, now: Timestamp) -> anyhow::Result<()> {
    let format = "--format=%(refname)%00%(committerdate:unix)";
    for line in Git::new(top, &["for-each-ref", format, REFS])
        .text()?
        .lines()
    {
        if let Some((name, at)) = line.split_once('\0')
            && now.duration_since(Timestamp::from_second(at.parse()?)?) >= KEPT_FOR
        {
            Git::new(top, &["update-ref", "-d", name]).bytes()?;
            tracing::info!(name: "kept.dropped", copy = name, why = "old", "kept.dropped");
        }
    }
    Ok(())
}

pub fn drop_one(top: &Path, id: &str) -> anyhow::Result<()> {
    let name = format!("{REFS}{}", find(top, id)?.id);
    Git::new(top, &["update-ref", "-d", &name]).bytes()?;
    tracing::info!(name: "kept.dropped", copy = name, why = "asked", "kept.dropped");
    Ok(())
}

pub fn find(top: &Path, id: &str) -> anyhow::Result<Copy> {
    list(top)?
        .into_iter()
        .find(|copy| copy.id == id)
        .with_context(|| {
            format!(
                "{} has no copy {id:?}: see {COMMAND} list, or name the checkout it was taken in with --checkout",
                top.display()
            )
        })
}
