use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use proof::{CheckedOut, commit_written_in};

use super::{Checkout, GIT, KnownCommit};
use crate::first_look::work_tree::is_in_no_repository;

const CHANGES_NOTHING_AND_PRINTS_PLAINLY: [&str; 9] = [
    "--no-pager",
    "--no-optional-locks",
    "--no-advice",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.quotePath=false",
    "-c",
    "core.hooksPath=/dev/null",
];
const NO_LAZY_FETCH_ENV: &str = "GIT_NO_LAZY_FETCH";
const NO_PROTOCOL: &str = "none";
const IN_ENGLISH: (&str, &str) = ("LC_ALL", "C");
const LEFT_SOME_OUT: i32 = 1;
const WOULD_REMOVE: &str = "Would remove ";
const STOPS_ITS_FOLDER: &str = "warning: could not lstat ";
const IN_NO_WORK_TREE: &str = "this operation must be run in a work tree";
const NOT_SET: i32 = 1;
const RUNS_IN: &str = "-C";
const NAMES_THE_REPOSITORY: &str = "--git-dir";
const GIT_FOLDER: &str = ".git";
const IS_SHARED_FROM_ELSEWHERE: &str = "commondir";
const MAY_SAY_IT_IS_ELSEWHERE: [&str; 5] = [
    "worktree",
    "include",
    "bare",
    "repositoryformatversion",
    "extensions",
];
const SAY_IT_IS_WHERE_IT_IS: [&str; 2] = ["bare = false", "repositoryformatversion = 0"];
pub(super) const BRANCHES: &str = "refs/heads/";
pub(super) const REMOTE_BRANCHES: &str = "refs/remotes/";
pub(super) const TAGS: &str = "refs/tags/";

#[derive(Debug, thiserror::Error)]
#[error("git {asked} in {} exits with {code}: {said}", folder.display())]
pub(super) struct Refused {
    asked: String,
    folder: PathBuf,
    code: i32,
    printed: Vec<u8>,
    said: String,
}

impl Refused {
    pub(super) fn may_have_left_out(&self, work_tree: &Path, place: &Path) -> bool {
        let cut_short: Vec<PathBuf> = self
            .said
            .lines()
            .filter_map(|line| line.strip_prefix(STOPS_ITS_FOLDER))
            .filter_map(|gone| Some(without_dots(&work_tree.join(gone)).parent()?.to_owned()))
            .collect();
        let may_hold_it = |folder: &PathBuf| folder.starts_with(place) || place.starts_with(folder);
        cut_short.is_empty() || cut_short.iter().any(may_hold_it)
    }
}

#[derive(Debug, Default)]
pub(super) struct Listing {
    pub(super) whole: Vec<PathBuf>,
    pub(super) cut_short: Option<Refused>,
}

pub(super) struct Look {
    folder: PathBuf,
    for_git: Vec<String>,
    paths_start_at: PathBuf,
    pub(super) checkout: Checkout,
    every_setting: OnceCell<BTreeMap<String, Vec<String>>>,
    objects_named: RefCell<BTreeMap<String, Option<String>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Untracked {
    Listed,
    LeftOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Submodules {
    LeftOut,
    WhenTheirCommitMoved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesNotInTheTree {
    Stay,
    Go,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Restores {
    WorkTree,
    WorkTreeAndIndex,
}

#[derive(Debug)]
pub(super) struct Changed {
    pub(super) path: PathBuf,
    pub(super) staged: bool,
    pub(super) added: bool,
    pub(super) unstaged: bool,
    pub(super) untracked: bool,
    pub(super) deleted: bool,
}

fn ask(folder: &Path, for_git: &[String], args: &[&str], paths: &[String]) -> Asked {
    let mut command = Command::new(GIT);
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(for_git)
        .args(CHANGES_NOTHING_AND_PRINTS_PLAINLY)
        .args(args)
        .current_dir(folder)
        .env(lane::GIT_PROTOCOLS_ENV, NO_PROTOCOL)
        .env(NO_LAZY_FETCH_ENV, "1")
        .env(IN_ENGLISH.0, IN_ENGLISH.1)
        .stdin(Stdio::null());
    if !paths.is_empty() {
        command.arg("--").args(paths);
    }
    let asked = args.join(" ");
    let output = command
        .output()
        .with_context(|| format!("cannot run git {asked} in {}", folder.display()))?;
    let code = output.status.code();
    tracing::debug!(name: "git.run", args = asked, dir = %folder.display(), code, "git.run");
    match code {
        Some(0) => Ok(Ok(output.stdout)),
        Some(code) => Ok(Err(Refused {
            asked,
            folder: folder.to_owned(),
            code,
            printed: output.stdout,
            said: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })),
        None => bail!(
            "git {asked} in {} was ended by {}",
            folder.display(),
            output.status
        ),
    }
}

fn settings_in(listed: &[u8]) -> BTreeMap<String, Vec<String>> {
    let mut every: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in String::from_utf8_lossy(listed).split_terminator('\0') {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        every
            .entry(key.to_owned())
            .or_default()
            .push(value.to_owned());
    }
    every
}

fn key_as_listed(key: &str) -> String {
    let Some((section, rest)) = key.split_once('.') else {
        return key.to_ascii_lowercase();
    };
    let section = section.to_ascii_lowercase();
    match rest.rsplit_once('.') {
        Some((named, last)) => format!("{section}.{named}.{}", last.to_ascii_lowercase()),
        None => format!("{section}.{}", rest.to_ascii_lowercase()),
    }
}

type Asked = anyhow::Result<Result<Vec<u8>, Refused>>;

fn one_path(answer: &[u8]) -> PathBuf {
    let line = answer.strip_suffix(b"\n").unwrap_or(answer);
    PathBuf::from(OsStr::from_bytes(line))
}

fn text(answer: &[u8]) -> String {
    String::from_utf8_lossy(answer).trim_end().to_owned()
}

fn paths_in(answer: &[u8]) -> impl Iterator<Item = PathBuf> {
    answer
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
}

fn place(
    folder: &Path,
    for_git: &[String],
    what: &str,
) -> anyhow::Result<Result<PathBuf, Refused>> {
    let args = ["rev-parse", "--path-format=absolute", what];
    Ok(ask(folder, for_git, &args, &[])?.map(|answer| one_path(&answer)))
}

fn finds_no_repository(folder: &Path, for_git: &[String]) -> bool {
    let mut runs_in = folder.to_owned();
    let mut words = for_git.iter();
    while let Some(word) = words.next() {
        if word.starts_with(NAMES_THE_REPOSITORY) {
            return false;
        }
        if word == RUNS_IN
            && let Some(named) = words.next()
        {
            runs_in.push(named);
        }
    }
    is_in_no_repository(&runs_in)
}

fn may_move_the_work_tree(line: &str) -> bool {
    let line = line.trim().to_ascii_lowercase();
    !SAY_IT_IS_WHERE_IT_IS.contains(&line.as_str())
        && MAY_SAY_IT_IS_ELSEWHERE
            .iter()
            .any(|word| line.contains(word))
}

struct Places {
    git_dir: PathBuf,
    work_tree: Option<PathBuf>,
    inside: PathBuf,
}

impl Places {
    fn read_without_git(folder: &Path) -> Option<Places> {
        let top = folder.canonicalize().ok()?;
        let git_dir = top.join(GIT_FOLDER);
        let me = rustix::process::geteuid().as_raw();
        let is_my_folder = |path: &Path| {
            path.symlink_metadata()
                .is_ok_and(|there| there.is_dir() && there.uid() == me)
        };
        let is_whole = is_my_folder(&top)
            && is_my_folder(&git_dir)
            && ["objects", "refs"]
                .iter()
                .all(|part| git_dir.join(part).is_dir())
            && !git_dir.join(IS_SHARED_FROM_ELSEWHERE).exists();
        let settings = std::fs::read_to_string(git_dir.join("config")).ok()?;
        if !is_whole || settings.lines().any(may_move_the_work_tree) {
            return None;
        }
        match CheckedOut::written_in(&git_dir)? {
            CheckedOut::Ref(name) if !name.starts_with("refs/") => None,
            _ => Some(Places {
                git_dir,
                work_tree: Some(top),
                inside: PathBuf::new(),
            }),
        }
    }

    fn at_once(folder: &Path, for_git: &[String]) -> anyhow::Result<Option<Places>> {
        if for_git.is_empty()
            && let Some(places) = Places::read_without_git(folder)
        {
            return Ok(Some(places));
        }
        let all = [
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--show-toplevel",
            "--show-prefix",
        ];
        let answers = ask(folder, for_git, &all, &[])?.unwrap_or_default();
        let answers: Vec<&[u8]> = answers.split(|byte| *byte == b'\n').collect();
        let [git_dir, work_tree, inside, b""] = answers[..] else {
            return Ok(None);
        };
        Ok(Some(Places {
            git_dir: one_path(git_dir),
            work_tree: Some(one_path(work_tree)),
            inside: one_path(inside),
        }))
    }

    fn seen_from(self, folder: &Path, for_git: Vec<String>) -> Look {
        let Places {
            git_dir,
            work_tree,
            inside,
        } = self;
        Look {
            folder: folder.to_owned(),
            paths_start_at: work_tree.as_deref().unwrap_or(folder).join(inside),
            for_git,
            checkout: Checkout { git_dir, work_tree },
            every_setting: OnceCell::new(),
            objects_named: RefCell::default(),
        }
    }
}

impl Look {
    pub(super) fn at(folder: &Path, for_git: Vec<String>) -> anyhow::Result<Option<Look>> {
        if !folder.is_dir() {
            return Ok(None);
        }
        if let Some(places) = Places::at_once(folder, &for_git)? {
            return Ok(Some(places.seen_from(folder, for_git)));
        }
        let place = |what| place(folder, &for_git, what);
        let Ok(git_dir) = place("--git-dir")? else {
            return Ok(None);
        };
        let places = Places {
            git_dir,
            inside: place("--show-prefix")?.unwrap_or_default(),
            work_tree: place("--show-toplevel")?.ok(),
        };
        Ok(Some(places.seen_from(folder, for_git)))
    }

    pub(super) fn in_a_work_tree(
        folder: &Path,
        for_git: Vec<String>,
    ) -> anyhow::Result<Option<Look>> {
        if !folder.is_dir() {
            return Ok(None);
        }
        if let Some(places) = Places::at_once(folder, &for_git)? {
            return Ok(Some(places.seen_from(folder, for_git)));
        }
        let place = |what| place(folder, &for_git, what);
        let git_dir = match place("--git-dir")? {
            Ok(git_dir) => git_dir,
            Err(_) if finds_no_repository(folder, &for_git) => return Ok(None),
            Err(refused) => return Err(refused.into()),
        };
        let work_tree = match place("--show-toplevel")? {
            Ok(work_tree) => work_tree,
            Err(refused) if refused.said.contains(IN_NO_WORK_TREE) => return Ok(None),
            Err(refused) => return Err(refused.into()),
        };
        let places = Places {
            git_dir,
            inside: place("--show-prefix")??,
            work_tree: Some(work_tree),
        };
        Ok(Some(places.seen_from(folder, for_git)))
    }

    fn bytes(&self, args: &[&str], paths: &[String]) -> anyhow::Result<Vec<u8>> {
        Ok(ask(&self.folder, &self.for_git, args, paths)??)
    }

    fn answer(&self, args: &[&str]) -> anyhow::Result<Option<String>> {
        Ok(ask(&self.folder, &self.for_git, args, &[])?
            .ok()
            .map(|answer| text(&answer))
            .filter(|answer| !answer.is_empty()))
    }

    fn lines(&self, args: &[&str]) -> anyhow::Result<Vec<String>> {
        let answer = self.bytes(args, &[])?;
        Ok(text(&answer).lines().map(str::to_owned).collect())
    }

    fn work_tree(&self) -> anyhow::Result<&Path> {
        self.checkout.work_tree.as_deref().ok_or_else(|| {
            Refused {
                asked: String::from("rev-parse --show-toplevel"),
                folder: self.folder.clone(),
                code: 128,
                printed: Vec::new(),
                said: String::from(IN_NO_WORK_TREE),
            }
            .into()
        })
    }

    pub(super) fn setting(&self, key: &str) -> anyhow::Result<Option<String>> {
        let last = self.values_of(key)?.last();
        Ok(last.filter(|value| !value.is_empty()).cloned())
    }

    fn values_of(&self, key: &str) -> anyhow::Result<&[String]> {
        let every = match self.every_setting.get() {
            Some(every) => every,
            None => {
                let listed = ask(
                    &self.folder,
                    &self.for_git,
                    &["config", "--list", "-z"],
                    &[],
                )?;
                self.every_setting
                    .get_or_init(|| settings_in(&listed.unwrap_or_default()))
            }
        };
        let values = every.get(&key_as_listed(key));
        Ok(values.map(Vec::as_slice).unwrap_or_default())
    }

    pub(super) fn settings(&self, key: &str) -> anyhow::Result<Vec<String>> {
        let values = self.values_of(key)?;
        Ok(if values.iter().all(String::is_empty) {
            Vec::new()
        } else {
            values.to_vec()
        })
    }

    fn switched(&self, key: &str) -> anyhow::Result<Option<String>> {
        if self.values_of(key)?.is_empty() {
            return Ok(None);
        }
        let asked = ["config", "--type=bool", "--get", key];
        match ask(&self.folder, &self.for_git, &asked, &[])? {
            Ok(answer) => Ok(Some(text(&answer))),
            Err(Refused { code: NOT_SET, .. }) => Ok(None),
            Err(refused) => Err(refused.into()),
        }
    }

    pub(super) fn is_turned_off(&self, key: &str) -> anyhow::Result<bool> {
        Ok(self.switched(key)?.as_deref() == Some("false"))
    }

    pub(super) fn is_turned_on(&self, key: &str) -> anyhow::Result<bool> {
        Ok(self.switched(key)?.as_deref() == Some("true"))
    }

    fn object(&self, revision: &str, kind: &str) -> anyhow::Result<Option<String>> {
        let revision = if revision == "-" { "@{-1}" } else { revision };
        let named = format!("{revision}^{{{kind}}}");
        if let Some(known) = self.objects_named.borrow().get(&named) {
            return Ok(known.clone());
        }
        let asked = [
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &named,
        ];
        let object = self.answer(&asked)?;
        self.objects_named
            .borrow_mut()
            .insert(named, object.clone());
        Ok(object)
    }

    pub(super) fn commit(&self, revision: &str) -> anyhow::Result<Option<String>> {
        if let Some(commit) = commit_written_in(&self.checkout.git_dir, revision) {
            return Ok(Some(commit));
        }
        self.object(revision, "commit")
    }

    pub(super) fn tree(&self, revision: &str) -> anyhow::Result<Option<String>> {
        self.object(revision, "tree")
    }

    pub(super) fn tree_of_head(&self) -> anyhow::Result<String> {
        if let Some(tree) = self.tree("HEAD")? {
            return Ok(tree);
        }
        let empty = self.bytes(&["hash-object", "-t", "tree", "/dev/null"], &[])?;
        Ok(text(&empty))
    }

    pub(super) fn full_name(&self, revision: &str) -> anyhow::Result<Option<String>> {
        let revision = match revision {
            "-" => "@{-1}",
            option if option.starts_with('-') => return Ok(None),
            named => named,
        };
        let name = self.answer(&["rev-parse", "--symbolic-full-name", revision])?;
        Ok(name.filter(|name| name.starts_with("refs/")))
    }

    pub(super) fn branch(&self) -> anyhow::Result<Option<String>> {
        let head = match CheckedOut::written_in(&self.checkout.git_dir) {
            Some(CheckedOut::Ref(name)) => Some(name),
            Some(CheckedOut::ACommit) => None,
            None => self.answer(&["symbolic-ref", "--quiet", "HEAD"])?,
        };
        Ok(head.and_then(|name| name.strip_prefix(BRANCHES).map(str::to_owned)))
    }

    pub(super) fn refs(&self, pattern: &str) -> anyhow::Result<Vec<String>> {
        self.lines(&["for-each-ref", "--format=%(refname)", pattern])
    }

    pub(super) fn remotes(&self) -> anyhow::Result<Vec<String>> {
        self.lines(&["remote"])
    }

    pub(super) fn holds(&self, commit: &str, ancestor: &str) -> anyhow::Result<bool> {
        let asked = ["merge-base", "--is-ancestor", ancestor, commit];
        match ask(&self.folder, &self.for_git, &asked, &[])? {
            Ok(_) => Ok(true),
            Err(Refused { code: 1, .. }) => Ok(false),
            Err(refused) => Err(refused.into()),
        }
    }

    pub(super) fn has_a_merge(&self, range: &str) -> anyhow::Result<bool> {
        let merges = self.lines(&["rev-list", "--max-count=1", "--merges", range])?;
        Ok(!merges.is_empty())
    }

    pub(super) fn commits(&self, which: &[&str]) -> anyhow::Result<Vec<KnownCommit>> {
        let only_here: BTreeSet<String> = self
            .lines(&[&["rev-list"], which, &["--not", "--remotes"]].concat())?
            .into_iter()
            .collect();
        let every = self.lines(&[&["rev-list"], which].concat())?;
        Ok(every
            .into_iter()
            .map(|id| KnownCommit {
                on_a_remote: !only_here.contains(&id),
                id,
            })
            .collect())
    }

    pub(super) fn is_a_file(&self, named: &str) -> bool {
        self.paths_start_at.join(named).symlink_metadata().is_ok()
    }

    pub(super) fn tracked(&self, paths: &[String]) -> anyhow::Result<Vec<PathBuf>> {
        self.work_tree()?;
        let answer = self.bytes(&["ls-files", "--full-name", "-z"], paths)?;
        Ok(paths_in(&answer).collect())
    }

    pub(super) fn ignored(&self, paths: &[String]) -> anyhow::Result<Vec<PathBuf>> {
        let everywhere = [self.work_tree()?.to_string_lossy().into_owned()];
        let paths = if paths.is_empty() { &everywhere } else { paths };
        let asked = [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--full-name",
            "-z",
        ];
        Ok(paths_in(&self.bytes(&asked, paths)?).collect())
    }

    pub(super) fn changes(
        &self,
        paths: &[String],
        untracked: Untracked,
        submodules: Submodules,
    ) -> anyhow::Result<Vec<Changed>> {
        let asked = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            match untracked {
                Untracked::Listed => "--untracked-files=all",
                Untracked::LeftOut => "--untracked-files=no",
            },
            match submodules {
                Submodules::LeftOut => "--ignore-submodules=all",
                Submodules::WhenTheirCommitMoved => "--ignore-submodules=dirty",
            },
        ];
        self.bytes(&asked, paths)?
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| match entry {
                [index, work_tree, b' ', path @ ..] => Ok(Changed {
                    path: PathBuf::from(OsStr::from_bytes(path)),
                    staged: !matches!(index, b' ' | b'?'),
                    added: *index == b'A',
                    unstaged: !matches!(work_tree, b' ' | b'?'),
                    untracked: *index == b'?',
                    deleted: *work_tree == b'D',
                }),
                _ => bail!(
                    "cannot read git status's entry {:?}",
                    String::from_utf8_lossy(entry)
                ),
            })
            .collect()
    }

    pub(super) fn index_differs_from(
        &self,
        tree: &str,
        paths: &[String],
    ) -> anyhow::Result<Vec<PathBuf>> {
        self.index_against(tree, &[], paths)
    }

    fn index_against(
        &self,
        tree: &str,
        only: &[&str],
        paths: &[String],
    ) -> anyhow::Result<Vec<PathBuf>> {
        let asked = [
            "diff-index",
            "--cached",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "-z",
        ];
        let answer = self.bytes(&[&asked, only, &[tree]].concat(), paths)?;
        Ok(paths_in(&answer).collect())
    }

    pub(super) fn lost_to(
        &self,
        tree: &str,
        paths: &[String],
        restores: Restores,
        files_not_in_the_tree: FilesNotInTheTree,
    ) -> anyhow::Result<Vec<PathBuf>> {
        let work_tree = self.work_tree()?;
        let mut lost: BTreeSet<PathBuf> = self
            .changes(paths, Untracked::LeftOut, Submodules::LeftOut)?
            .into_iter()
            .filter(|changed| changed.unstaged || restores == Restores::WorkTreeAndIndex)
            .map(|changed| changed.path)
            .collect();
        if files_not_in_the_tree == FilesNotInTheTree::Stay && !lost.is_empty() {
            let asked = ["ls-tree", "-r", "-z", "--name-only", "--full-tree", tree];
            let in_the_tree: BTreeSet<PathBuf> = paths_in(&self.bytes(&asked, &[])?).collect();
            lost.retain(|path| in_the_tree.contains(path));
        }
        for path in self.index_against(tree, &["--diff-filter=D"], paths)? {
            files_at(work_tree, path, &mut lost)?;
        }
        Ok(lost.into_iter().collect())
    }

    pub(super) fn would_clean(
        &self,
        options: &[&str],
        paths: &[String],
    ) -> anyhow::Result<Vec<PathBuf>> {
        let work_tree = self.work_tree()?;
        let mut files = BTreeSet::new();
        let Listing { whole, cut_short } = self.would_clean_whole(options, paths)?;
        if let Some(refused) = cut_short {
            return Err(refused.into());
        }
        for path in whole {
            files_at(work_tree, path, &mut files)?;
        }
        Ok(files.into_iter().collect())
    }

    pub(super) fn would_clean_whole(
        &self,
        options: &[&str],
        paths: &[String],
    ) -> anyhow::Result<Listing> {
        let work_tree = self.work_tree()?;
        let asked = [&["clean", "--dry-run"], options].concat();
        let (answer, cut_short) = match ask(&self.folder, &self.for_git, &asked, paths)? {
            Ok(answer) => (answer, None),
            Err(mut refused) if refused.code == LEFT_SOME_OUT => {
                (std::mem::take(&mut refused.printed), Some(refused))
            }
            Err(refused) => return Err(refused.into()),
        };
        let mut whole = Vec::new();
        for line in answer.split(|byte| *byte == b'\n') {
            if let Some(named) = line.strip_prefix(WOULD_REMOVE.as_bytes()) {
                let named = self.paths_start_at.join(unquoted(named));
                let named = without_dots(&named);
                let inside = named.strip_prefix(work_tree).with_context(|| {
                    format!("git clean names {}, outside its work tree", named.display())
                })?;
                whole.push(inside.to_owned());
            }
        }
        Ok(Listing { whole, cut_short })
    }
}

fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                plain.pop();
            }
            std::path::Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

fn files_at(work_tree: &Path, path: PathBuf, found: &mut BTreeSet<PathBuf>) -> anyhow::Result<()> {
    let mut left = vec![path];
    while let Some(path) = left.pop() {
        let whole = work_tree.join(&path);
        let Ok(at) = whole.symlink_metadata() else {
            continue;
        };
        if !at.is_dir() {
            found.insert(path);
            continue;
        }
        let cannot_list = || format!("cannot list {}", whole.display());
        for entry in whole.read_dir().with_context(cannot_list)? {
            left.push(path.join(entry.with_context(cannot_list)?.file_name()));
        }
    }
    Ok(())
}

fn unquoted(name: &[u8]) -> PathBuf {
    let Some(quoted) = name
        .strip_prefix(b"\"")
        .and_then(|name| name.strip_suffix(b"\""))
    else {
        return PathBuf::from(OsStr::from_bytes(name));
    };
    let mut plain = Vec::new();
    let mut rest = quoted;
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        if *byte != b'\\' {
            plain.push(*byte);
            continue;
        }
        if let [
            high @ b'0'..=b'3',
            middle @ b'0'..=b'7',
            low @ b'0'..=b'7',
            after @ ..,
        ] = rest
        {
            plain.push((high - b'0') * 64 + (middle - b'0') * 8 + (low - b'0'));
            rest = after;
        } else if let Some((escaped, after)) = rest.split_first() {
            plain.push(match escaped {
                b'a' => 0x07,
                b'b' => 0x08,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 0x0b,
                b'f' => 0x0c,
                b'r' => b'\r',
                other => *other,
            });
            rest = after;
        }
    }
    PathBuf::from(OsStr::from_bytes(&plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sets_up(folder: &Path, args: &[&str]) {
        let mut command = Command::new(GIT);
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let ran = command.args(args).current_dir(folder).output().unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
    }

    #[test]
    fn a_checkout_is_read_without_git_only_where_git_finds_the_same() {
        let folder = tempfile::tempdir().unwrap();
        let top = folder.path().join("top");
        std::fs::create_dir_all(top.join("inside")).unwrap();
        sets_up(&top, &["init", "-q", "-b", "main"]);
        let read = |folder: &Path| Places::read_without_git(folder);
        let asked = |what| place(&top, &[], what).unwrap().unwrap();

        let plain = read(&top).unwrap();
        assert_eq!(plain.git_dir, asked("--git-dir"));
        assert_eq!(plain.work_tree, Some(asked("--show-toplevel")));
        assert_eq!(plain.inside, asked("--show-prefix"));

        assert!(read(&top.join("inside")).is_none());
        assert!(read(&top.join(GIT_FOLDER)).is_none());
        assert!(read(folder.path()).is_none());
        for (key, value) in [
            ("core.worktree", "../inside"),
            ("core.bare", "true"),
            ("core.repositoryFormatVersion", "1"),
            ("include.path", "elsewhere"),
            ("extensions.worktreeConfig", "true"),
        ] {
            let config = top.join(".git/config");
            let before = std::fs::read(&config).unwrap();
            sets_up(&top, &["config", key, value]);
            assert!(read(&top).is_none(), "{key}");
            std::fs::write(&config, before).unwrap();
        }
        assert!(read(&top).is_some());
        for broken in [".git/objects", ".git/refs", ".git/HEAD"] {
            let aside = top.join("aside");
            std::fs::rename(top.join(broken), &aside).unwrap();
            assert!(read(&top).is_none(), "{broken}");
            std::fs::rename(&aside, top.join(broken)).unwrap();
        }
        std::fs::rename(top.join(GIT_FOLDER), folder.path().join("moved")).unwrap();
        std::fs::write(top.join(GIT_FOLDER), "gitdir: ../moved").unwrap();
        assert!(read(&top).is_none());
    }

    #[test]
    fn a_listing_cut_short_may_have_left_out_what_the_folder_it_stopped_in_holds() {
        let after = |said: &str| Refused {
            asked: String::from("clean --dry-run"),
            folder: PathBuf::from("/top/src"),
            code: LEFT_SOME_OUT,
            printed: Vec::new(),
            said: said.to_owned(),
        };
        let state = Path::new("/top/data/.wf");
        for (gone, may_have) in [
            ("data/.wf/a.tmp", true),
            ("data/.wf/jobs/1.out", true),
            ("data/a.tmp", true),
            ("src/../data/a.tmp", true),
            ("target/a.tmp", false),
            ("data/other/a.tmp", false),
        ] {
            let said = format!(
                "warning: unable to access 'x/.gitignore': Permission denied\nwarning: could not lstat {gone}\n: No such file or directory"
            );
            let refused = after(&said);
            assert_eq!(
                refused.may_have_left_out(Path::new("/top"), state),
                may_have,
                "{gone}"
            );
        }
        for unexplained in ["", "warning: something else"] {
            let refused = after(unexplained);
            assert!(refused.may_have_left_out(Path::new("/top"), state));
        }
    }

    #[test]
    fn a_name_git_quoted_is_read_back() {
        for (quoted, plain) in [
            ("sp ace", "sp ace"),
            (r#""a\tb\n\"c\"\\""#, "a\tb\n\"c\"\\"),
            (r#""\303\251\001""#, "\u{e9}\u{1}"),
        ] {
            assert_eq!(unquoted(quoted.as_bytes()), PathBuf::from(plain));
        }
    }
}
