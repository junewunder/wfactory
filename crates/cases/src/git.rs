use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context, bail};
use proof::POINTS_GIT_ELSEWHERE;

const BRANCH: &str = "main";
pub(crate) const GIT_DIR: &str = ".git";
const LINKED_TREES_DIR: &str = "worktrees";
const THE_SAME_ON_EVERY_MACHINE: [(&str, &str); 8] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "case"),
    ("GIT_AUTHOR_EMAIL", "case@localhost"),
    ("GIT_AUTHOR_DATE", "@0 +0000"),
    ("GIT_COMMITTER_NAME", "case"),
    ("GIT_COMMITTER_EMAIL", "case@localhost"),
    ("GIT_COMMITTER_DATE", "@0 +0000"),
];

fn ran(dir: &Path, args: &[&str]) -> anyhow::Result<Output> {
    ran_with(dir, args, &[])
}

fn ran_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> anyhow::Result<Output> {
    let mut command = Command::new("git");
    for variable in POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(args)
        .current_dir(dir)
        .envs(env.iter().copied())
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git {} in {}", args.join(" "), dir.display()))
}

fn bytes(dir: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = ran(dir, args)?;
    if !output.status.success() {
        return Err(failed(dir, args, &output));
    }
    Ok(output.stdout)
}

fn answer(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    Ok(String::from_utf8_lossy(&bytes(dir, args)?)
        .trim()
        .to_owned())
}

fn holds(dir: &Path, args: &[&str]) -> anyhow::Result<bool> {
    let output = ran(dir, args)?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failed(dir, args, &output)),
    }
}

fn failed(dir: &Path, args: &[&str], output: &Output) -> anyhow::Error {
    anyhow::anyhow!(
        "git {} in {} failed with {}: {}",
        args.join(" "),
        dir.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

pub(crate) fn commit_named(root: &Path, revision: &str) -> anyhow::Result<String> {
    commit_found(root, &[], revision)
}

pub(crate) fn commit_named_in_its_own(repo: &Path, revision: &str) -> anyhow::Result<String> {
    commit_found(repo, &["--git-dir", GIT_DIR], revision)
}

fn commit_found(root: &Path, looks_in: &[&str], revision: &str) -> anyhow::Result<String> {
    let commit = format!("{revision}^{{commit}}");
    let names = ["rev-parse", "--verify", "--end-of-options", &commit];
    answer(root, &[looks_in, &names].concat()).with_context(|| {
        format!("{revision:?} names no commit in {}: give a branch, tag or commit id, and fetch it first if only the remote has it", root.display())
    })
}

pub(crate) fn publish_to_an_origin_of_its_own(repo: &Path, origin: &Path) -> anyhow::Result<()> {
    let format = answer(repo, &["rev-parse", "--show-object-format"])?;
    let shown = origin.to_string_lossy();
    answer(
        repo,
        &[
            "init",
            "-q",
            "--bare",
            "--template=",
            &format!("--initial-branch={BRANCH}"),
            &format!("--object-format={format}"),
            &shown,
        ],
    )?;
    answer(repo, &["remote", "add", "origin", &shown])?;
    answer(
        repo,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "push",
            "-q",
            "--set-upstream",
            "origin",
            BRANCH,
        ],
    )?;
    Ok(())
}

pub(crate) fn tree_of(root: &Path, commit: &str) -> anyhow::Result<String> {
    let tree = format!("{commit}^{{tree}}");
    answer(root, &["rev-parse", "--verify", "--end-of-options", &tree])
}

pub(crate) fn can_read(dir: &Path, object: &str) -> anyhow::Result<bool> {
    holds(dir, &["cat-file", "-e", object])
}

pub(crate) fn refuse_missing(root: &Path, what: &str, commit: &str) -> anyhow::Result<()> {
    if !can_read(root, commit)? {
        bail!(
            "git has no commit {commit} in {}, its {what}: fetch it first",
            root.display()
        );
    }
    let kind = answer(root, &["cat-file", "-t", commit])?;
    if kind != "commit" {
        bail!("its {what} {commit} is a {kind}, not a commit");
    }
    Ok(())
}

pub(crate) fn keep_without_a_work_tree(
    repo: &Path,
    name: &str,
    commit: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        repo.join(GIT_DIR).is_dir(),
        "{} is not a repository of its own, so it cannot keep the handed-in commit {commit}",
        repo.display()
    );
    refuse_missing(repo, "handed-in commit", commit)?;
    answer(repo, &["update-ref", name, commit])?;
    answer(repo, &["config", "core.bare", "true"])?;
    Ok(())
}

pub(crate) fn forget_linked_trees(repo: &Path) -> anyhow::Result<()> {
    let linked = repo.join(GIT_DIR).join(LINKED_TREES_DIR);
    match std::fs::remove_dir_all(&linked) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", linked.display()))
        }
        _ => Ok(()),
    }
}

pub(crate) struct FileAt {
    pub(crate) content: Vec<u8>,
    pub(crate) executable: bool,
}

pub(crate) fn file_at(root: &Path, commit: &str, path: &str) -> anyhow::Result<FileAt> {
    let listed = answer(
        root,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "-z",
            "--full-tree",
            commit,
            "--",
            path,
        ],
    )?;
    let entry = listed.split('\0').find_map(|entry| {
        let (what, at) = entry.split_once('\t')?;
        (at == path).then_some(what)
    });
    let Some(entry) = entry else {
        bail!("{commit} has no file {path}: write its path from the top of the repository");
    };
    let mut fields = entry.split(' ');
    let executable = match fields.next() {
        Some("100644") => false,
        Some("100755") => true,
        _ => bail!("{path} at {commit} is a directory, symbolic link or submodule, not a file"),
    };
    let object = fields
        .nth(1)
        .with_context(|| format!("git gave no object for {path} at {commit}"))?;
    Ok(FileAt {
        content: bytes(root, &["cat-file", "blob", object])?,
        executable,
    })
}

pub(crate) fn directories_of(repo: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let shown =
        |what| answer(repo, &["rev-parse", "--path-format=absolute", what]).map(PathBuf::from);
    let shared = shown("--git-common-dir")?;
    let holder = match shared.parent() {
        Some(parent) if shared.ends_with(GIT_DIR) => parent.to_path_buf(),
        _ => shared,
    };
    Ok(std::iter::once(holder)
        .chain(shown("--show-toplevel").ok())
        .collect())
}

pub(crate) fn descends_from(root: &Path, base: &str, head: &str) -> anyhow::Result<bool> {
    holds(root, &["merge-base", "--is-ancestor", base, head])
}

pub(crate) fn added_or_changed(root: &Path, base: &str, head: &str) -> anyhow::Result<Vec<String>> {
    let listed = bytes(
        root,
        &[
            "diff-tree",
            "-r",
            "-z",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "--diff-filter=AMT",
            base,
            head,
        ],
    )?;
    listed
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| {
            String::from_utf8(path.to_vec()).with_context(|| {
                format!(
                    "{head} changed {:?}, whose path is not UTF-8, so a case's file cannot name it",
                    String::from_utf8_lossy(path)
                )
            })
        })
        .collect()
}

pub(crate) fn parents_of(root: &Path, commit: &str) -> anyhow::Result<Vec<String>> {
    let line = answer(
        root,
        &[
            "rev-list",
            "--parents",
            "--no-walk",
            "--end-of-options",
            commit,
        ],
    )?;
    Ok(line.split_whitespace().skip(1).map(str::to_owned).collect())
}

pub(crate) fn adds_no_work(root: &Path, base: &str, head: &str) -> anyhow::Result<bool> {
    holds(root, &["diff", "--quiet", &format!("{base}...{head}")])
}

pub(crate) fn changed_paths(tree: &Path, base: &str) -> anyhow::Result<Vec<String>> {
    let changed = ["diff", "--name-only", "--no-renames", "-z", base, "--"];
    let untracked = ["ls-files", "--others", "--exclude-standard", "-z"];
    let mut paths = listed(tree, &changed)?;
    paths.extend(listed(tree, &untracked)?);
    Ok(paths.into_iter().collect())
}

pub(crate) fn changed_on_branch(
    repo: &Path,
    base: &str,
    branch: &str,
) -> anyhow::Result<Vec<String>> {
    let tip = format!("refs/heads/{branch}");
    let changed = [
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        base,
        &tip,
        "--",
    ];
    Ok(listed(repo, &changed)?.into_iter().collect())
}

fn listed(dir: &Path, args: &[&str]) -> anyhow::Result<BTreeSet<String>> {
    Ok(bytes(dir, args)?
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

pub(crate) fn make_repository_of_its_own(
    root: &Path,
    repo: &Path,
    base: &str,
) -> anyhow::Result<()> {
    let format = answer(root, &["rev-parse", "--show-object-format"])?;
    std::fs::create_dir_all(repo).with_context(|| format!("cannot create {}", repo.display()))?;
    answer(
        repo,
        &[
            "init",
            "-q",
            "--template=",
            &format!("--object-format={format}"),
        ],
    )?;
    let from = root.to_string_lossy();
    answer(
        repo,
        &[
            "-c",
            "protocol.version=2",
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--no-recurse-submodules",
            &from,
            base,
        ],
    )?;
    answer(
        repo,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "checkout",
            "-q",
            "-B",
            BRANCH,
            base,
        ],
    )?;
    Ok(())
}

pub(crate) fn commit_all_in_a_new_repository(root: &Path, repo: &Path) -> anyhow::Result<()> {
    let format = answer(root, &["rev-parse", "--show-object-format"])?;
    let (branch, format) = (
        format!("--initial-branch={BRANCH}"),
        format!("--object-format={format}"),
    );
    let steps: [&[&str]; 3] = [
        &["init", "-q", "--template=", &branch, &format],
        &["add", "--all", "--force"],
        &["commit", "-q", "-m", "Start"],
    ];
    for args in steps {
        let output = ran_with(repo, args, &THE_SAME_ON_EVERY_MACHINE)?;
        if !output.status.success() {
            return Err(failed(repo, args, &output));
        }
    }
    Ok(())
}

pub(crate) fn tracked_manifests(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let pattern = format!(":(top,glob){}/*.toml", crate::CASES_DIR);
    listed(root, &["ls-files", "-z", "--", &pattern])
}

pub(crate) fn tracked_or_new(root: &Path, dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let dir = dir.to_string_lossy();
    let listed = bytes(
        root,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            &dir,
        ],
    )?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

pub(crate) fn commit_patch(repo: &Path, base: &str, patch: &Path) -> anyhow::Result<String> {
    let shown = patch.to_string_lossy();
    answer(
        repo,
        &["-c", "apply.whitespace=nowarn", "apply", "--cached", &shown],
    )
    .context("the patch does not apply to the case's base revision")?;
    let tree = answer(repo, &["write-tree"])?;
    answer(
        repo,
        &[
            "-c",
            "user.name=case",
            "-c",
            "user.email=case@localhost",
            "commit-tree",
            &tree,
            "-p",
            base,
            "-m",
            "Apply an alternative",
        ],
    )
}
