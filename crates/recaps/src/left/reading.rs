use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use sha2::{Digest, Sha256};
use together::{AUTHOR_AND_SUBJECT, kept_when_rewritten};
use wf::first_look::WorkTree;

const STASH: &str = "refs/stash";
const BRANCHES: &str = "refs/heads/";
const REMOTE_BRANCHES: &str = "refs/remotes/";
const BEGINS_A_COMMIT: u8 = 1;
const BETWEEN_PARTS: char = '\u{1f}';
const LOOKED_AT_FOR_A_NUL: usize = 8_000;
const FILES_AND_LINES: [&str; 5] = ["-z", "--raw", "--numstat", "--no-abbrev", "--no-renames"];
const COMMITS_ALONE: [&str; 1] = ["-z"];
const HOLDS_THE_UNTRACKED: &str = "^3";
const BEGINS_A_STASH_MESSAGE: [&str; 2] = ["WIP on ", "On "];
const ON_NO_BRANCH: &str = "(no branch)";
const OF_A_SUBMODULE: &[u8] = b"160000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blob {
    Gone,
    Is(String),
    NotRead,
}

#[derive(Debug, Clone)]
pub struct FileLeft {
    pub path: PathBuf,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    pub blob: Blob,
}

pub struct Tree {
    pub tree: WorkTree,
    pub branch: Option<String>,
    head: Option<String>,
}

pub struct Uncommitted {
    pub file: FileLeft,
    pub at: Timestamp,
}

pub struct Stash {
    pub number: usize,
    pub id: String,
    pub at: Timestamp,
    pub says: String,
    pub branch: Option<String>,
    pub files: Vec<FileLeft>,
}

#[derive(Clone)]
pub struct Commit {
    pub id: String,
    pub at: Timestamp,
    pub subject: String,
    pub branch: Option<String>,
    pub parents: Vec<String>,
    pub written: String,
    pub files: Vec<FileLeft>,
}

impl Commit {
    pub fn no_longer_here(id: &str) -> Commit {
        Commit {
            id: id.to_owned(),
            at: Timestamp::UNIX_EPOCH,
            subject: String::new(),
            branch: None,
            parents: Vec::new(),
            written: String::new(),
            files: Vec::new(),
        }
    }

    pub fn is_no_longer_here(&self) -> bool {
        self.written.is_empty()
    }
}

pub fn path_of(bytes: &[u8]) -> PathBuf {
    PathBuf::from(OsStr::from_bytes(bytes))
}

pub fn fields(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    answer
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

pub fn given(input: &[u8]) -> anyhow::Result<File> {
    let mut file = tempfile::tempfile().context("cannot make a file of what git is asked")?;
    file.write_all(input)
        .and_then(|()| file.rewind())
        .context("cannot write what git is asked")?;
    Ok(file)
}

fn as_time(second: &str) -> anyhow::Result<Timestamp> {
    second
        .parse()
        .ok()
        .and_then(|second| Timestamp::from_second(second).ok())
        .with_context(|| format!("cannot read git's time {second:?}"))
}

fn is_no_object(id: &[u8]) -> bool {
    id.iter().all(|digit| *digit == b'0')
}

fn after_a_line_break(line: &[u8]) -> &[u8] {
    line.strip_prefix(b"\n").unwrap_or(line)
}

pub fn raw_blob(line: &[u8]) -> Option<Blob> {
    let mut parts = after_a_line_break(line)
        .strip_prefix(b":")?
        .split(|byte| *byte == b' ')
        .skip(1);
    let mode = parts.next()?;
    let id = parts.nth(1)?;
    Some(if is_no_object(mode) {
        Blob::Gone
    } else if is_no_object(id) || mode == OF_A_SUBMODULE {
        Blob::NotRead
    } else {
        Blob::Is(String::from_utf8_lossy(id).into_owned())
    })
}

#[derive(Default)]
struct Files(BTreeMap<PathBuf, FileLeft>);

impl Files {
    fn take<'a>(&mut self, line: &'a [u8], rest: &mut impl Iterator<Item = &'a [u8]>) {
        if let Some(blob) = raw_blob(line) {
            if let Some(path) = rest.next().map(path_of) {
                let file = FileLeft {
                    path: path.clone(),
                    added: None,
                    removed: None,
                    blob,
                };
                self.0.insert(path, file);
            }
            return;
        }
        let mut parts = after_a_line_break(line).splitn(3, |byte| *byte == b'\t');
        let mut count = || std::str::from_utf8(parts.next()?).ok()?.parse().ok();
        let (added, removed) = (count(), count());
        if let Some(file) = parts.next().and_then(|path| self.0.get_mut(&path_of(path))) {
            file.added = added;
            file.removed = removed;
        }
    }

    fn all_in(answer: &[u8]) -> Files {
        let mut files = Files::default();
        let mut rest = fields(answer);
        while let Some(line) = rest.next() {
            files.take(line, &mut rest);
        }
        files
    }

    fn into_vec(self) -> Vec<FileLeft> {
        self.0.into_values().collect()
    }
}

pub fn trees_of(here: &WorkTree) -> anyhow::Result<Vec<Tree>> {
    let answer = here.git(&["worktree", "list", "--porcelain", "-z"], None, None)?;
    let mut trees = Vec::new();
    let mut top: Option<WorkTree> = None;
    let mut head = None;
    let mut branch = None;
    for field in answer.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            top = Some(path_of(path))
                .filter(|path| path.is_dir())
                .and_then(|path| WorkTree::around(&path).filter(|tree| is_at(tree, &path)))
                .filter(|tree| tree.repository == here.repository);
        } else if let Some(id) = field.strip_prefix(b"HEAD ") {
            head = (!is_no_object(id)).then(|| String::from_utf8_lossy(id).into_owned());
        } else if let Some(name) = field.strip_prefix(b"branch ") {
            let name = String::from_utf8_lossy(name);
            branch = Some(name.strip_prefix(BRANCHES).unwrap_or(&name).to_owned());
        } else if field.is_empty() {
            let (head, branch) = (head.take(), branch.take());
            trees.extend(top.take().map(|tree| Tree { tree, branch, head }));
        }
    }
    if !trees.iter().any(|known| known.tree == *here) {
        trees.push(Tree {
            tree: here.clone(),
            branch: None,
            head: commit_at(here, "HEAD"),
        });
    }
    Ok(trees)
}

fn is_at(tree: &WorkTree, path: &Path) -> bool {
    path.canonicalize().is_ok_and(|path| path == tree.folder())
}

pub fn commit_at(tree: &WorkTree, revision: &str) -> Option<String> {
    let commit = format!("{revision}^{{commit}}");
    let answer = tree.git(&["rev-parse", "--verify", "--quiet", &commit], None, None);
    Some(String::from_utf8_lossy(&answer.ok()?).trim().to_owned())
}

impl Tree {
    pub fn uncommitted(&self) -> anyhow::Result<Vec<Uncommitted>> {
        let tree = &self.tree;
        let base = match &self.head {
            Some(head) => head.clone(),
            None => {
                let asked = ["hash-object", "-t", "tree", "--stdin"];
                String::from_utf8_lossy(&tree.git(&asked, None, None)?)
                    .trim()
                    .to_owned()
            }
        };
        let mut asked = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
        ];
        asked.extend(FILES_AND_LINES);
        asked.push(&base);
        let mut files = Files::all_in(&tree.git(&asked, None, None)?);
        let asked = ["ls-files", "--others", "--exclude-standard", "-z"];
        let is_a_repository = |path: &&[u8]| path.ends_with(b"/");
        for path in fields(&tree.git(&asked, None, None)?).filter(|path| !is_a_repository(path)) {
            let path = path_of(path);
            let file = FileLeft {
                added: lines_in(&tree.folder().join(&path)),
                removed: Some(0),
                blob: Blob::NotRead,
                path: path.clone(),
            };
            files.0.insert(path, file);
        }
        let mut files = files.into_vec();
        self.hash(&mut files)?;
        let head_at = match &self.head {
            Some(head) => {
                let answer = tree.git(&["log", "-1", "--format=%ct", head, "--"], None, None)?;
                as_time(String::from_utf8_lossy(&answer).trim())?
            }
            None => Timestamp::UNIX_EPOCH,
        };
        Ok(files
            .into_iter()
            .map(|file| Uncommitted {
                at: written_at(&tree.folder().join(&file.path)).unwrap_or(head_at),
                file,
            })
            .collect())
    }

    fn hash(&self, files: &mut [FileLeft]) -> anyhow::Result<()> {
        let mut named = Vec::new();
        let mut hashed = Vec::new();
        for file in files.iter_mut().filter(|file| file.blob == Blob::NotRead) {
            let whole = self.tree.folder().join(&file.path);
            let Ok(there) = whole.symlink_metadata() else {
                continue;
            };
            let name = file.path.as_os_str().as_bytes();
            if there.is_symlink() {
                let target = std::fs::read_link(&whole)?;
                let target = given(target.as_os_str().as_bytes())?;
                let id = self
                    .tree
                    .git(&["hash-object", "--stdin"], None, Some(target))?;
                file.blob = Blob::Is(String::from_utf8_lossy(&id).trim().to_owned());
            } else if there.is_file()
                && fits_a_line(name)
                && !name.starts_with(b"\"")
                && File::open(&whole).is_ok()
            {
                named.extend_from_slice(name);
                named.push(b'\n');
                hashed.push(file);
            }
        }
        if hashed.is_empty() {
            return Ok(());
        }
        let asked = ["hash-object", "--stdin-paths"];
        let ids = self.tree.git(&asked, None, Some(given(&named)?))?;
        for (file, id) in hashed
            .into_iter()
            .zip(String::from_utf8_lossy(&ids).lines())
        {
            file.blob = Blob::Is(id.to_owned());
        }
        Ok(())
    }
}

pub fn fits_a_line(path: &[u8]) -> bool {
    !path.contains(&b'\n')
}

fn written_at(file: &Path) -> Option<Timestamp> {
    let written = file.symlink_metadata().ok()?.modified().ok()?;
    Timestamp::try_from(written).ok()
}

fn lines_in(file: &Path) -> Option<u64> {
    let there = file.symlink_metadata().ok()?;
    if there.is_symlink() {
        return Some(1);
    }
    if !there.is_file() {
        return None;
    }
    let mut content = Vec::new();
    File::open(file).ok()?.read_to_end(&mut content).ok()?;
    if content
        .iter()
        .take(LOOKED_AT_FOR_A_NUL)
        .any(|byte| *byte == 0)
    {
        return None;
    }
    let ended = content.iter().filter(|byte| **byte == b'\n').count() as u64;
    let has_an_open_end = content.last().is_some_and(|byte| *byte != b'\n');
    Some(ended + u64::from(has_an_open_end))
}

pub struct StashName {
    pub number: usize,
    pub id: String,
    pub says: String,
}

pub fn names_of_stashes(here: &WorkTree) -> anyhow::Result<Vec<StashName>> {
    let lines = lines_on_stashes(here, "--format=%H%x1f%gs")?;
    let named = lines.into_iter().enumerate().filter_map(|(number, line)| {
        let (id, says) = line.split_once(BETWEEN_PARTS)?;
        Some(StashName {
            number,
            id: id.to_owned(),
            says: says.to_owned(),
        })
    });
    Ok(named.collect())
}

pub fn stashes(here: &WorkTree) -> anyhow::Result<Vec<Stash>> {
    lines_on_stashes(here, "--format=%H%x1f%P%x1f%ct%x1f%gs")?
        .iter()
        .enumerate()
        .map(|(number, line)| stash(here, number, line))
        .collect()
}

fn lines_on_stashes(here: &WorkTree, format: &str) -> anyhow::Result<Vec<String>> {
    let any = here.git(&["for-each-ref", STASH], None, None)?;
    if any.is_empty() {
        return Ok(Vec::new());
    }
    let asked = [
        "log",
        "--walk-reflogs",
        "--no-patch",
        "-z",
        format,
        STASH,
        "--",
    ];
    let answer = here.git(&asked, None, None)?;
    Ok(fields(&answer)
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect())
}

fn stash(here: &WorkTree, number: usize, line: &str) -> anyhow::Result<Stash> {
    let unread = || format!("cannot read git's line about a stash {line:?}");
    let mut parts = line.splitn(4, BETWEEN_PARTS);
    let mut part = || parts.next().with_context(unread);
    let (id, parents, second, says) = (part()?, part()?, part()?, part()?);
    let base = parents.split(' ').next().with_context(unread)?;
    let changes = |from: &[&str]| {
        let mut asked = vec!["diff-tree", "-r", "--root", "--no-commit-id"];
        asked.extend(FILES_AND_LINES);
        asked.extend(from);
        here.git(&asked, None, None)
    };
    let mut files = Files::all_in(&changes(&[base, id])?);
    if parents.split(' ').count() > 2 {
        let untracked = changes(&[&format!("{id}{HOLDS_THE_UNTRACKED}")])?;
        files.0.extend(Files::all_in(&untracked).0);
    }
    let branch = BEGINS_A_STASH_MESSAGE
        .iter()
        .find_map(|begins| says.strip_prefix(begins))
        .and_then(|rest| rest.split_once(':'))
        .map(|(branch, _)| branch.to_owned())
        .filter(|branch| branch != ON_NO_BRANCH);
    Ok(Stash {
        number,
        id: id.to_owned(),
        at: as_time(second)?,
        says: says.to_owned(),
        branch,
        files: files.into_vec(),
    })
}

fn refs_in(here: &WorkTree, below: &str) -> anyhow::Result<Vec<String>> {
    let answer = here.git(&["for-each-ref", "--format=%(refname)", below], None, None)?;
    Ok(String::from_utf8_lossy(&answer)
        .lines()
        .map(str::to_owned)
        .collect())
}

pub fn commits_on_no_remote(
    here: &WorkTree,
    trees: &[Tree],
    left_out: &[&Tree],
    default_without_a_remote: Option<&str>,
) -> anyhow::Result<Vec<Commit>> {
    let not_theirs: HashSet<&str> = left_out
        .iter()
        .filter_map(|tree| tree.branch.as_deref())
        .collect();
    let refs = refs_in(here, BRANCHES)?;
    let branches = refs.iter().map(String::as_str).filter(|name| {
        name.strip_prefix(BRANCHES)
            .is_some_and(|branch| !not_theirs.contains(branch))
    });
    let on_no_branch = trees
        .iter()
        .filter(|tree| tree.branch.is_none())
        .filter_map(|tree| tree.head.as_deref());
    let tips: Vec<&str> = branches.chain(on_no_branch).collect();
    commits_no_remote_has(here, &tips, default_without_a_remote, &FILES_AND_LINES)
}

pub fn unpushed_where_a_remote_is_followed(
    here: &WorkTree,
    left_out: &[&Tree],
) -> anyhow::Result<Vec<Commit>> {
    let there: HashSet<String> = refs_in(here, REMOTE_BRANCHES)?.into_iter().collect();
    let asked = ["for-each-ref", "--format=%(refname) %(upstream)", BRANCHES];
    let answer = here.git(&asked, None, None)?;
    let answer = String::from_utf8_lossy(&answer);
    let is_left_out = |name: &str| {
        let branch = name.strip_prefix(BRANCHES);
        left_out.iter().any(|tree| tree.branch.as_deref() == branch)
    };
    let tips: Vec<&str> = answer
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(name, followed)| there.contains(*followed) && !is_left_out(name))
        .map(|(name, _)| name)
        .collect();
    commits_no_remote_has(here, &tips, None, &COMMITS_ALONE)
}

fn commits_no_remote_has(
    here: &WorkTree,
    tips: &[&str],
    default_without_a_remote: Option<&str>,
    asked_of_each: &[&str],
) -> anyhow::Result<Vec<Commit>> {
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let mut input: String = tips.iter().map(|tip| format!("{tip}\n")).collect();
    let remote = refs_in(here, REMOTE_BRANCHES)?;
    for known in remote
        .iter()
        .map(String::as_str)
        .chain(default_without_a_remote)
    {
        input.push_str(&format!("^{known}\n"));
    }
    commits_in_the_log(here, &["--date-order"], asked_of_each, &input)
}

pub fn commit_named(here: &WorkTree, id: &str) -> anyhow::Result<Commit> {
    let asked = ["--max-count=1", "--diff-merges=first-parent"];
    commits_in_the_log(here, &asked, &FILES_AND_LINES, &format!("{id}\n"))?
        .pop()
        .with_context(|| format!("git tells nothing about the commit {id}"))
}

fn commits_in_the_log(
    here: &WorkTree,
    how: &[&str],
    asked_of_each: &[&str],
    input: &str,
) -> anyhow::Result<Vec<Commit>> {
    let format = format!("--format=%x01%H%x1f%ct%x1f%S%x1f%P%x1f{AUTHOR_AND_SUBJECT}");
    let mut asked = vec![
        "log",
        "--source",
        "--root",
        &format,
        "--no-ext-diff",
        "--no-textconv",
    ];
    asked.extend(how);
    asked.extend(asked_of_each);
    asked.push("--stdin");
    let answer = here.git(&asked, None, Some(given(input.as_bytes())?))?;
    let mut found: Vec<(Commit, Files)> = Vec::new();
    let mut rest = fields(&answer);
    while let Some(line) = rest.next() {
        if let Some(head) = line.strip_prefix(&[BEGINS_A_COMMIT]) {
            found.push((commit(&String::from_utf8_lossy(head))?, Files::default()));
        } else if let Some((_, files)) = found.last_mut() {
            files.take(line, &mut rest);
        }
    }
    Ok(found
        .into_iter()
        .map(|(commit, files)| Commit {
            files: files.into_vec(),
            ..commit
        })
        .collect())
}

fn commit(head: &str) -> anyhow::Result<Commit> {
    let unread = || format!("cannot read git's line about a commit {head:?}");
    let mut parts = head.splitn(5, BETWEEN_PARTS);
    let mut part = || parts.next().with_context(unread);
    let (id, second, source, parents, written) = (part()?, part()?, part()?, part()?, part()?);
    let subject = written.splitn(4, BETWEEN_PARTS).nth(3);
    Ok(Commit {
        id: id.to_owned(),
        at: as_time(second)?,
        branch: source.strip_prefix(BRANCHES).map(str::to_owned),
        subject: subject.with_context(unread)?.to_owned(),
        parents: parents.split_whitespace().map(str::to_owned).collect(),
        written: kept_when_rewritten(written),
        files: Vec::new(),
    })
}

pub fn blobs_at(tree: &WorkTree, places: &[(&str, &Path)]) -> anyhow::Result<Vec<Option<String>>> {
    if places.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = Vec::new();
    for (commit, path) in places {
        input.extend_from_slice(commit.as_bytes());
        input.push(b':');
        input.extend_from_slice(path.as_os_str().as_bytes());
        input.push(b'\n');
    }
    let asked = ["cat-file", "--batch-check=%(objectname)"];
    let answer = tree.git(&asked, None, Some(given(&input)?))?;
    Ok(answer
        .split(|byte| *byte == b'\n')
        .take(places.len())
        .map(|line| {
            let line = std::str::from_utf8(line).ok()?;
            let is_an_id = line.bytes().all(|byte| byte.is_ascii_hexdigit());
            is_an_id.then(|| line.to_owned())
        })
        .collect())
}

pub fn sha256_of(
    tree: &WorkTree,
    blobs: &HashSet<&str>,
) -> anyhow::Result<HashMap<String, String>> {
    of_each_blob(tree, blobs, |content| {
        format!("{:x}", Sha256::digest(content))
    })
}

pub fn contents_of(
    tree: &WorkTree,
    blobs: &HashSet<&str>,
) -> anyhow::Result<HashMap<String, Vec<u8>>> {
    of_each_blob(tree, blobs, <[u8]>::to_vec)
}

fn of_each_blob<T>(
    tree: &WorkTree,
    blobs: &HashSet<&str>,
    reads: impl Fn(&[u8]) -> T,
) -> anyhow::Result<HashMap<String, T>> {
    let mut found = HashMap::new();
    if blobs.is_empty() {
        return Ok(found);
    }
    let input: String = blobs.iter().map(|id| format!("{id}\n")).collect();
    let answer = tree.git(
        &["cat-file", "--batch"],
        None,
        Some(given(input.as_bytes())?),
    )?;
    let mut rest = answer.as_slice();
    while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
        let head = String::from_utf8_lossy(&rest[..end]).into_owned();
        rest = &rest[end + 1..];
        let mut words = head.split(' ');
        let (Some(id), Some(_), Some(size)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let size: usize = size
            .parse()
            .with_context(|| format!("cannot read git's line about a file {head:?}"))?;
        let content = rest
            .get(..size)
            .with_context(|| format!("git gave less of the file {id} than it said"))?;
        found.insert(id.to_owned(), reads(content));
        rest = rest.get(size + 1..).unwrap_or_default();
    }
    Ok(found)
}
