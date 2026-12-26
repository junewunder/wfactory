use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

pub const POINTS_GIT_ELSEWHERE: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

const PLAIN: [&str; 8] = [
    "--no-optional-locks",
    "--literal-pathspecs",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
];

const HEAD: &str = "HEAD";
const GIT: &str = ".git";
const POINTS_TO: &str = "gitdir:";
const SHARED_WITH: &str = "commondir";
const REFTABLES: &str = "reftable/tables.list";
const HOLD_ONLY_COMMITS: [&str; 2] = ["refs/heads/", "refs/remotes/"];
const CLIMBS: &str = "..";
const NAMES_A_REF: &str = "ref:";
const SHORTEST_ID: usize = 40;
const REGULAR_FILE: &str = "100";
const NOT_REACHED_BY_THE_TERMINALS_SIGNALS: i32 = 0;

pub fn bytes(dir: &Path, args: &[&str], paths: &[OsString]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new("git");
    for variable in POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(PLAIN)
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .process_group(NOT_REACHED_BY_THE_TERMINALS_SIGNALS);
    if !paths.is_empty() {
        command.arg("--").args(paths);
    }
    let shown = args.join(" ");
    let output = command
        .output()
        .with_context(|| format!("cannot run git {shown} in {}", dir.display()))?;
    tracing::debug!(name: "git.run", args = shown, dir = %dir.display(), code = output.status.code(), "git.run");
    if !output.status.success() {
        bail!(
            "git {shown} in {} failed with {}: {}",
            dir.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn done(dir: &Path, args: &[&str], paths: &[OsString]) -> anyhow::Result<()> {
    bytes(dir, args, paths).map(|_| ())
}

pub fn line(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let answer = bytes(dir, args, &[])?;
    Ok(String::from_utf8_lossy(&answer).trim_end().to_owned())
}

pub fn path(dir: &Path, args: &[&str]) -> anyhow::Result<PathBuf> {
    let answer = bytes(dir, args, &[])?;
    let path = answer.strip_suffix(b"\n").unwrap_or(&answer);
    Ok(PathBuf::from(OsStr::from_bytes(path)))
}

pub fn fields(answer: &[u8]) -> impl Iterator<Item = &OsStr> {
    answer
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(OsStr::from_bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    OnlyInBase,
    OnlyInCandidate,
    InBoth,
}

pub struct Side {
    pub mode: String,
    object: String,
}

pub struct Change {
    pub path: PathBuf,
    pub kind: Kind,
    pub base: Side,
    pub candidate: Side,
}

impl Side {
    pub fn regular_file(&self) -> Option<&str> {
        self.mode
            .starts_with(REGULAR_FILE)
            .then_some(self.object.as_str())
    }

    pub fn content(&self, dir: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        self.regular_file()
            .map(|object| bytes(dir, &["cat-file", "blob", object], &[]))
            .transpose()
    }

    pub fn text(&self, dir: &Path) -> anyhow::Result<Option<String>> {
        self.content(dir)?
            .map(String::from_utf8)
            .transpose()
            .context("it is not UTF-8")
    }
}

pub fn changes(dir: &Path, base: &str, paths: &[OsString]) -> anyhow::Result<Vec<Change>> {
    let answer = bytes(
        dir,
        &[
            "diff-index",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--ignore-submodules=none",
            "-z",
            base,
        ],
        paths,
    )?;
    read_changes(&answer)
}

pub fn changes_between(dir: &Path, base: &str, candidate: &str) -> anyhow::Result<Vec<Change>> {
    let answer = bytes(
        dir,
        &[
            "diff-tree",
            "-r",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "-z",
            base,
            candidate,
        ],
        &[],
    )?;
    read_changes(&answer)
}

fn read_changes(answer: &[u8]) -> anyhow::Result<Vec<Change>> {
    let mut changes = Vec::new();
    let mut fields = fields(answer);
    while let (Some(how), Some(path)) = (fields.next(), fields.next()) {
        let how = how.to_string_lossy();
        let parts: Vec<&str> = how.trim_start_matches(':').split(' ').collect();
        let [base_mode, mode, base_object, object, kind] = parts[..] else {
            bail!("cannot read git's change {how:?}");
        };
        let side = |mode: &str, object: &str| Side {
            mode: mode.to_owned(),
            object: object.to_owned(),
        };
        changes.push(Change {
            path: PathBuf::from(path),
            kind: match kind {
                "D" => Kind::OnlyInBase,
                "A" => Kind::OnlyInCandidate,
                _ => Kind::InBoth,
            },
            base: side(base_mode, base_object),
            candidate: side(mode, object),
        });
    }
    Ok(changes)
}

pub fn commit(dir: &Path, revision: &str) -> anyhow::Result<String> {
    line(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .with_context(|| {
        format!("{revision:?} names no commit here: give a branch, tag or commit id, and fetch it first if only the remote has it")
    })
}

pub fn status(top: &Path) -> anyhow::Result<String> {
    line(
        top,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
}

pub fn head_names(top: &Path) -> anyhow::Result<String> {
    line(top, &["rev-parse", "--symbolic-full-name", "HEAD"])
}

pub fn git_folder_of(top: &Path) -> Option<PathBuf> {
    let git = top.join(GIT);
    if git.is_dir() {
        return Some(git);
    }
    let pointer = std::fs::read_to_string(&git).ok()?;
    Some(top.join(pointer.strip_prefix(POINTS_TO)?.trim()))
}

pub fn shared_git_folder(own: &Path) -> PathBuf {
    std::fs::read_to_string(own.join(SHARED_WITH))
        .map_or_else(|_| own.to_owned(), |shared| own.join(shared.trim()))
}

fn is_an_id(text: &str) -> bool {
    text.len() >= SHORTEST_ID && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn commit_written_in(git_folder: &Path, named: &str) -> Option<String> {
    let holds_a_ref = |name: &str| {
        HOLD_ONLY_COMMITS
            .iter()
            .any(|folder| name.starts_with(folder))
            && !name.contains(CLIMBS)
    };
    let written = if named == HEAD {
        match CheckedOut::written_in(git_folder)? {
            CheckedOut::ACommit => git_folder.join(HEAD),
            CheckedOut::Ref(name) if holds_a_ref(&name) => shared_git_folder(git_folder).join(name),
            CheckedOut::Ref(_) => return None,
        }
    } else if holds_a_ref(named) && !git_folder.join(REFTABLES).exists() {
        shared_git_folder(git_folder).join(named)
    } else {
        return None;
    };
    let written = std::fs::read_to_string(written).ok()?;
    let id = written.trim();
    is_an_id(id).then(|| id.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedOut {
    Ref(String),
    ACommit,
}

impl CheckedOut {
    pub fn written_in(git_folder: &Path) -> Option<CheckedOut> {
        if git_folder.join(REFTABLES).exists() {
            return None;
        }
        let head = git_folder.join(HEAD);
        if head.is_symlink() {
            return None;
        }
        let head = std::fs::read_to_string(head).ok()?;
        let head = head.trim();
        let Some(name) = head.strip_prefix(NAMES_A_REF).map(str::trim) else {
            return is_an_id(head).then_some(CheckedOut::ACommit);
        };
        let named = shared_git_folder(git_folder).join(name);
        let names_another = named.is_symlink()
            || std::fs::read_to_string(named).is_ok_and(|there| there.starts_with(NAMES_A_REF));
        (!names_another).then(|| CheckedOut::Ref(name.to_owned()))
    }
}

pub fn commit_written_at(top: &Path, named: &str) -> Option<String> {
    commit_written_in(&git_folder_of(top)?, named)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn git(folder: &Path, args: &[&str]) -> Option<String> {
        let mut command = Command::new("git");
        for variable in POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command.args(args).current_dir(folder).output().unwrap();
        let said = String::from_utf8(output.stdout).unwrap().trim().to_owned();
        output.status.success().then_some(said)
    }

    #[test]
    fn a_commit_is_read_from_its_ref_as_git_says_it_or_left_to_git() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().join("top");
        let linked = folder.path().join("linked");
        std::fs::create_dir(&top).unwrap();
        let made = |args: &[&str]| git(&top, args).unwrap();
        let read =
            |tree: &Path, named: &str| commit_written_in(&git_folder_of(tree).unwrap(), named);
        made(&["init", "-q", "-b", "main"]);
        assert_eq!(read(&top, HEAD), None);
        let tree = made(&["hash-object", "-w", "-t", "tree", "/dev/null"]);
        let named = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        let commit =
            |message: &str| made(&[&named[..], &["commit-tree", "-m", message, &tree]].concat());
        let [first, second] = [commit("first"), commit("second")];
        made(&["update-ref", "refs/heads/main", &first]);
        made(&["update-ref", "refs/heads/side", &second]);
        made(&["update-ref", "refs/remotes/origin/main", &second]);
        made(&[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ]);
        let path = linked.to_str().unwrap();
        made(&["worktree", "add", "-q", path, "side"]);
        for (from, name, commit) in [
            (&top, HEAD, &first),
            (&top, "refs/heads/side", &second),
            (&top, "refs/remotes/origin/main", &second),
            (&linked, HEAD, &second),
            (&linked, "refs/heads/main", &first),
        ] {
            assert_eq!(read(from, name).as_ref(), Some(commit), "{name}");
            let asked = git(from, &["rev-parse", name]);
            assert_eq!(asked.as_ref(), Some(commit), "{name}");
        }
        for left_to_git in [
            "main",
            "HEAD~0",
            "refs/heads/main~0",
            "refs/heads/none",
            "refs/heads/../../HEAD",
            "refs/remotes/origin/HEAD",
        ] {
            assert_eq!(read(&top, left_to_git), None, "{left_to_git}");
        }
        made(&["checkout", "-q", "--detach", &second]);
        assert_eq!(read(&top, HEAD), Some(second));
        made(&["pack-refs", "--all"]);
        assert_eq!(read(&top, "refs/heads/main"), None);
    }

    fn as_git_says(folder: &Path) -> CheckedOut {
        git(folder, &["symbolic-ref", "--quiet", HEAD]).map_or(CheckedOut::ACommit, CheckedOut::Ref)
    }

    #[test]
    fn what_is_checked_out_is_read_as_git_says_it_or_left_to_git() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().join("top");
        let linked = folder.path().join("linked");
        let made = |args: &[&str]| git(&top, args).unwrap();
        std::fs::create_dir(&top).unwrap();
        made(&["init", "-q", "-b", "main"]);
        let read = |tree: &Path| CheckedOut::written_in(&git_folder_of(tree).unwrap());
        assert_eq!(read(&top), Some(as_git_says(&top)));
        let tree = made(&["hash-object", "-w", "-t", "tree", "/dev/null"]);
        let named = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        let commit = made(&[&named[..], &["commit-tree", "-m", "a", &tree]].concat());
        made(&["update-ref", "refs/heads/main", &commit]);
        made(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "a/b",
            linked.to_str().unwrap(),
        ]);
        assert_eq!(
            read(&linked),
            Some(CheckedOut::Ref("refs/heads/a/b".into()))
        );
        assert_eq!(read(&top), Some(as_git_says(&top)));
        made(&["symbolic-ref", "refs/heads/a/b", "refs/heads/main"]);
        assert_eq!(read(&linked), None);
        let main = CheckedOut::Ref("refs/heads/main".into());
        let becomes_a_link_to_main = |name: &str| {
            let file = top.join(GIT).join(name);
            std::fs::remove_file(&file).unwrap();
            std::os::unix::fs::symlink("refs/heads/main", &file).unwrap();
        };
        becomes_a_link_to_main("refs/heads/a/b");
        assert_eq!(as_git_says(&linked), main);
        assert_eq!(read(&linked), None);
        becomes_a_link_to_main(HEAD);
        assert_eq!(as_git_says(&top), main);
        assert_eq!(read(&top), None);
        assert_eq!(commit_written_at(&top, HEAD), None);
        made(&["checkout", "-q", "--detach"]);
        assert_eq!(read(&top), Some(CheckedOut::ACommit));
        assert_eq!(as_git_says(&top), CheckedOut::ACommit);
    }

    #[test]
    fn what_a_repository_of_reftables_has_checked_out_is_left_to_git() {
        let folder = tempfile::tempdir().unwrap();
        git(folder.path(), &["init", "-q", "--ref-format=reftable"]).unwrap();
        assert_eq!(CheckedOut::written_in(&folder.path().join(GIT)), None);
    }
}
