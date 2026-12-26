mod of_branch;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsStr;
use std::fmt::{Display, Formatter};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use jobs::bytes_in_words;
use machines::opened_session::State;
use os::{DiskUse, DiskWalk, ListedProcess, Process, Processes, Ps, System};
use serde::Serialize;
use store::Store;
use tracker::OpenedSession;

use crate::check::Globs;
use crate::fence::age_in_words;
use crate::git::Git;
use crate::ignored_files::{IgnoredFiles, Removed};
use crate::pull_request::is_ancestor;
use crate::tree_asked::real;
use crate::workspace::hold_trees;
use crate::{DEFAULT_GIT_LIMIT, Error, Repo, TREES_LOCK};

pub use self::of_branch::{BranchTree, BranchTrees, TreeKept, TreesOnBranch};

pub const BUILDS_GO_AFTER: SignedDuration = SignedDuration::from_hours(7 * 24);

const PROCESSES_ANSWER_WITHIN: Duration = Duration::from_secs(30);
const NAMED_AT_MOST: usize = 5;
const SHORT_COMMIT: usize = 9;
const COMMAND_SHOWN_CHARS: usize = 80;
const NOT_LOOKED_AT_BY_GIT: u8 = b'S';
const LINKS_A_COMMIT: &[u8] = b"160000 ";
const UNDER_WAY: [(&str, &str); 7] = [
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase"),
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("sequencer", "a cherry-pick or revert of several commits"),
    ("BISECT_LOG", "a bisect"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadeAgain(Globs);

impl MadeAgain {
    pub fn new(patterns: impl IntoIterator<Item = impl Into<String>>) -> Result<MadeAgain, Error> {
        let globs = Globs::new(patterns, |pattern, why| Error::BadMadeAgainPattern {
            pattern,
            why,
        })?;
        Ok(MadeAgain(globs))
    }

    pub fn patterns(&self) -> &[String] {
        self.0.patterns()
    }

    fn names(&self, path: &Path) -> bool {
        path.ancestors()
            .filter(|part| !part.as_os_str().is_empty())
            .any(|part| part.to_str().is_some_and(|part| self.0.matches(part)))
    }
}

#[derive(Clone, Copy)]
pub struct Trees<'a> {
    pub store: &'a Store,
    pub state_dir: &'a Path,
    pub repo: &'a Repo,
    pub made_again: Option<&'a MadeAgain>,
    pub git_limit: Duration,
    pub now: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TreeFate {
    Goes,
    LosesItsBuilds,
    Stays,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IgnoredPath {
    pub path: String,
    pub bytes: u64,
}

impl Display for IgnoredPath {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.path, bytes_in_words(self.bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionInTree {
    pub app: String,
    pub session: String,
    pub last_heard: Timestamp,
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tree {
    pub path: PathBuf,
    pub gone: bool,
    pub size: DiskUse,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub in_default_branch: Option<bool>,
    pub uncommitted: Vec<String>,
    pub last_session: Option<SessionInTree>,
    pub builds: Vec<IgnoredPath>,
    pub other_ignored: Vec<IgnoredPath>,
    pub holds: Vec<String>,
    pub fate: TreeFate,
    pub because: String,
    #[serde(skip)]
    removable: Option<IgnoredFiles>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cleaned {
    pub tree: Tree,
    pub removed: bool,
    pub bytes_freed: u64,
    pub failed: Option<String>,
}

#[derive(Debug, Default)]
struct Entry {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    is_main: bool,
    is_bare: bool,
    locked: Option<String>,
}

struct Look {
    entries: Vec<Entry>,
    defaults: Vec<String>,
    common_dir: PathBuf,
    sessions: Vec<OpenedSession>,
    folders: BTreeMap<u32, PathBuf>,
    processes: Vec<ListedProcess>,
}

struct HeldByGit<'l> {
    uncommitted: Vec<String>,
    holds: Vec<String>,
    within: Vec<&'l Path>,
}

#[derive(Default)]
struct Contents {
    uncommitted: Vec<String>,
    holds: Vec<String>,
    builds: IgnoredFiles,
    others: IgnoredFiles,
}

enum LeftAlone {
    Main,
    OfWf,
    Gone,
    Locked(String),
    Unread(String),
    Session(SessionInTree),
    Process { pid: u32, command: String },
}

impl Display for LeftAlone {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            LeftAlone::Main => write!(f, "it is the main checkout"),
            LeftAlone::OfWf => write!(f, "it is wf's own, which clean and the lanes tidy up"),
            LeftAlone::Gone => write!(f, "its folder is gone, and git still lists it"),
            LeftAlone::Locked(why) if why.is_empty() => write!(f, "it is locked in git"),
            LeftAlone::Locked(why) => write!(f, "it is locked in git: {why}"),
            LeftAlone::Unread(why) => write!(f, "it could not be read: {why}"),
            LeftAlone::Session(session) => write!(
                f,
                "the {} session {} is open in it",
                session.app, session.session
            ),
            LeftAlone::Process { pid, command } => {
                write!(f, "process {pid} works in it (`{command}`)")
            }
        }
    }
}

impl Cleaned {
    pub fn not_yet(tree: Tree) -> Cleaned {
        let bytes_freed = match tree.fate {
            TreeFate::Goes => tree.size.bytes,
            TreeFate::LosesItsBuilds => tree.builds.iter().map(|build| build.bytes).sum(),
            TreeFate::Stays => 0,
        };
        Cleaned {
            tree,
            removed: false,
            bytes_freed,
            failed: None,
        }
    }
}

impl Trees<'_> {
    pub fn list(&self) -> Result<Vec<Tree>, Error> {
        let look = self.look()?;
        Ok(look
            .entries
            .iter()
            .map(|entry| {
                let mut tree = self.judged(&look, entry);
                if !tree.gone {
                    let others = look
                        .entries
                        .iter()
                        .map(|other| other.path.clone())
                        .filter(|other| *other != entry.path)
                        .collect::<HashSet<_>>();
                    tree.size = DiskWalk::default().measure_without(&entry.path, others);
                }
                tree
            })
            .collect())
    }

    pub fn clean(&self) -> Result<Vec<Cleaned>, Error> {
        let listed = self.list()?;
        Ok(listed.into_iter().map(|tree| self.cleaned(tree)).collect())
    }

    fn cleaned(&self, listed: Tree) -> Cleaned {
        let mut done = Cleaned {
            bytes_freed: 0,
            ..Cleaned::not_yet(listed)
        };
        let failed = match done.tree.fate {
            TreeFate::Stays => Ok(()),
            TreeFate::LosesItsBuilds => self.clears_builds(&mut done).map(|_| ()),
            TreeFate::Goes => self.removes(&mut done),
        };
        if let Err(error) = failed {
            done.failed = Some(error.to_string());
        }
        if let Some(why) = &done.failed {
            tracing::warn!(name: "trees.not_cleaned", tree = %done.tree.path.display(), why, "trees.not_cleaned");
        }
        done
    }

    fn still_so(&self, done: &mut Cleaned) -> Result<bool, Error> {
        let fate = done.tree.fate;
        let look = self.look()?;
        let entry = look
            .entries
            .iter()
            .find(|entry| entry.path == done.tree.path);
        let Some(entry) = entry else {
            done.tree.fate = TreeFate::Stays;
            done.tree.because = String::from("git no longer lists it");
            return Ok(false);
        };
        let size = std::mem::take(&mut done.tree.size);
        done.tree = Tree {
            size,
            ..self.judged(&look, entry)
        };
        Ok(done.tree.fate == fate)
    }

    fn clears_builds(&self, done: &mut Cleaned) -> Result<bool, Error> {
        if !self.still_so(done)? {
            return Ok(false);
        }
        let Some(builds) = done.tree.removable.take() else {
            return Ok(true);
        };
        let Removed {
            bytes_freed,
            failed,
        } = builds.remove();
        done.bytes_freed += bytes_freed;
        tracing::info!(name: "trees.builds_cleared", tree = %done.tree.path.display(), bytes_freed, "trees.builds_cleared");
        let all_went = failed.is_none();
        done.failed = failed;
        Ok(all_went)
    }

    fn removes(&self, done: &mut Cleaned) -> Result<(), Error> {
        if !self.clears_builds(done)? {
            return Ok(());
        }
        let _held = hold_trees(self.state_dir)?;
        if !self.still_so(done)? {
            return Ok(());
        }
        let path = done.tree.path.to_string_lossy().into_owned();
        self.git()
            .run(&self.repo.root, &["worktree", "remove", &path])?;
        done.removed = true;
        done.bytes_freed = done.tree.size.bytes;
        tracing::info!(name: "trees.removed", tree = path, commit = done.tree.commit, branch = done.tree.branch, bytes_freed = done.bytes_freed, "trees.removed");
        Ok(())
    }

    fn git(&self) -> Git<'static> {
        Git::limited_to(self.git_limit)
    }

    fn look(&self) -> Result<Look, Error> {
        let git = self.git();
        let root = &self.repo.root;
        let mut defaults = Vec::new();
        for name in [
            format!("refs/remotes/{}/{}", self.repo.remote, self.repo.branch),
            format!("refs/heads/{}", self.repo.branch),
        ] {
            let commit = format!("{name}^{{commit}}");
            let args = ["rev-parse", "--verify", "--quiet", &commit];
            if git.ran(root, &args)?.code == Some(0) {
                defaults.push(name);
            }
        }
        Look::around(&git, root, Some(self.store), defaults)
    }

    fn judged(&self, look: &Look, entry: &Entry) -> Tree {
        let gone = is_gone(&entry.path);
        let last_session = look.last_session(&entry.path);
        let mut alone = self.left_alone(look, entry, gone, last_session.as_ref());
        let mut contents = Contents::default();
        if !gone && !entry.is_bare {
            contents = self.contents(look, entry).unwrap_or_else(|error| {
                alone = Some(match alone.take() {
                    Some(known @ (LeftAlone::Main | LeftAlone::OfWf)) => known,
                    _ => LeftAlone::Unread(error.to_string()),
                });
                Contents::default()
            });
        }
        let (in_default_branch, commits) = match &entry.head {
            None => (None, Some(String::from("a branch with no commit yet"))),
            Some(head) => self
                .commits_held(look, entry, head)
                .unwrap_or_else(|error| (None, Some(format!("commit {head}, unread: {error}")))),
        };
        let mut holds = contents.holds;
        if !entry.is_bare {
            holds.extend(commits);
        }
        let builds = shown(&contents.builds, &entry.path);
        let (fate, because) = match alone {
            Some(why) => (TreeFate::Stays, why.to_string()),
            None => self.fate(entry, &holds, &builds, last_session.as_ref()),
        };
        Tree {
            path: entry.path.clone(),
            gone,
            size: DiskUse::default(),
            branch: entry.branch.clone(),
            commit: entry.head.clone(),
            in_default_branch,
            uncommitted: contents.uncommitted,
            last_session,
            builds,
            other_ignored: shown(&contents.others, &entry.path),
            holds,
            fate,
            because,
            removable: Some(contents.builds),
        }
    }

    fn left_alone(
        &self,
        look: &Look,
        entry: &Entry,
        gone: bool,
        last_session: Option<&SessionInTree>,
    ) -> Option<LeftAlone> {
        if entry.is_main {
            return Some(LeftAlone::Main);
        }
        if gone {
            return Some(LeftAlone::Gone);
        }
        if is_of_wf(self.state_dir, &entry.path) {
            return Some(LeftAlone::OfWf);
        }
        if let Some(why) = &entry.locked {
            return Some(LeftAlone::Locked(why.clone()));
        }
        if let Some(open) = last_session.filter(|session| session.open) {
            return Some(LeftAlone::Session(open.clone()));
        }
        look.process_in(&entry.path)
    }

    fn fate(
        &self,
        entry: &Entry,
        holds: &[String],
        builds: &[IgnoredPath],
        last_session: Option<&SessionInTree>,
    ) -> (TreeFate, String) {
        if holds.is_empty() {
            return (TreeFate::Goes, String::from("it holds nothing"));
        }
        if builds.is_empty() {
            return (TreeFate::Stays, String::from("it holds work"));
        }
        let heard = last_session.map(|session| session.last_heard);
        let Some(used) = heard.max(made_at(&entry.path)) else {
            return (
                TreeFate::Stays,
                String::from("it holds work, and nothing says when it was last used"),
            );
        };
        let idle = self.now.duration_since(used);
        if idle < BUILDS_GO_AFTER {
            return (
                TreeFate::Stays,
                format!(
                    "it holds work and was used {} ago: its builds may go after {} with no session",
                    age_in_words(idle),
                    age_in_words(BUILDS_GO_AFTER)
                ),
            );
        }
        (
            TreeFate::LosesItsBuilds,
            format!(
                "it holds work and had no session for {}",
                age_in_words(idle)
            ),
        )
    }

    fn contents(&self, look: &Look, entry: &Entry) -> Result<Contents, Error> {
        let git = self.git();
        let tree = entry.path.as_path();
        let HeldByGit {
            uncommitted,
            holds,
            within,
        } = look.held_by_git(&git, entry)?;
        let mut found = Contents {
            uncommitted,
            holds,
            ..Contents::default()
        };
        let is_a_build = |path: &Path| {
            let named = path
                .strip_prefix(tree)
                .is_ok_and(|path| self.made_again.is_some_and(|named| named.names(path)));
            named && !within.iter().any(|other| other.starts_with(path))
        };
        (found.builds, found.others) = IgnoredFiles::of(&git, tree)?.split(is_a_build);
        if !found.others.is_empty() {
            let named: Vec<String> = found
                .others
                .paths()
                .iter()
                .map(|path| within_tree(path, tree))
                .collect();
            found.holds.push(format!(
                "ignored files that the factory does not name as made again by a build: {}",
                some_of(&named)
            ));
        }
        Ok(found)
    }

    fn commits_held(
        &self,
        look: &Look,
        entry: &Entry,
        head: &str,
    ) -> Result<(Option<bool>, Option<String>), Error> {
        let git = self.git();
        let root = &self.repo.root;
        let short = &head[..head.len().min(SHORT_COMMIT)];
        let Some(default) = look.defaults.first() else {
            let held = format!(
                "commit {short}, with no branch {} here to look for it in",
                self.repo.branch
            );
            return Ok((None, Some(held)));
        };
        for default in &look.defaults {
            if is_ancestor(&git, root, head, default)? {
                return Ok((Some(true), None));
            }
        }
        let mut args = vec!["rev-list", "--count", head, "--not"];
        args.extend(look.defaults.iter().map(String::as_str));
        let count = git.run(root, &args)?;
        let commits = if count == "1" { "commit" } else { "commits" };
        let place = match &entry.branch {
            Some(branch) => format!("on branch {branch}"),
            None => {
                let contains = format!("--contains={head}");
                let on = git.run(
                    root,
                    &[
                        "for-each-ref",
                        "--count=1",
                        "--format=%(refname:short)",
                        &contains,
                        "refs/heads",
                        "refs/remotes",
                    ],
                )?;
                if on.is_empty() {
                    String::from("on no branch")
                } else {
                    format!("on no branch of its own, also on {on}")
                }
            }
        };
        let held = format!(
            "{count} {commits} that {} lacks, up to {short}, {place}",
            plain(default)
        );
        Ok((Some(false), Some(held)))
    }
}

impl Look {
    fn around(
        git: &Git<'_>,
        root: &Path,
        store: Option<&Store>,
        defaults: Vec<String>,
    ) -> Result<Look, Error> {
        let unread = |why| Error::WhoWorksWhereUnread { why };
        let processes = Ps::default()
            .list()
            .map_err(|error| unread(error.to_string()))?;
        let ids: BTreeSet<u32> = processes
            .iter()
            .map(|listed| listed.process.pid)
            .chain([std::process::id()])
            .collect();
        let folders =
            os::working_folders(System::HERE, &ids, PROCESSES_ANSWER_WITHIN).map_err(unread)?;
        if !folders.contains_key(&std::process::id()) {
            return Err(unread(String::from("not even this process was told of")));
        }
        let sessions = match store {
            Some(store) => tracker::opened_sessions(store.sql()?)?,
            None => Vec::new(),
        };
        Ok(Look {
            entries: entries(&git.bytes(root, &["worktree", "list", "--porcelain", "-z"], None)?),
            defaults,
            common_dir: common_dir(git, root)?,
            sessions,
            folders,
            processes,
        })
    }

    fn held_by_git(&self, git: &Git<'_>, entry: &Entry) -> Result<HeldByGit<'_>, Error> {
        let tree = entry.path.as_path();
        let unread = |why: &str| Error::NotAWorkTreeOfThisRepository {
            path: tree.to_path_buf(),
            why: why.to_owned(),
        };
        let top = git.run(tree, &["rev-parse", "--show-toplevel"])?;
        if Path::new(&top) != tree {
            return Err(unread("git finds another checkout around it"));
        }
        if common_dir(git, tree)? != self.common_dir {
            return Err(unread("it belongs to another repository"));
        }
        let mut holds = Vec::new();
        let uncommitted = uncommitted(git, tree)?;
        if !uncommitted.is_empty() {
            let count = uncommitted.len();
            let files = if count == 1 { "file" } else { "files" };
            holds.push(format!(
                "{count} uncommitted {files}: {}",
                some_of(&uncommitted)
            ));
        }
        let unwatched = not_looked_at_by_git(git, tree)?;
        if !unwatched.is_empty() {
            holds.push(format!(
                "files git is told not to look at for changes: {}",
                some_of(&unwatched)
            ));
        }
        let git_dir = PathBuf::from(git.run(tree, &["rev-parse", "--absolute-git-dir"])?);
        let under_way = UNDER_WAY
            .iter()
            .find(|(file, _)| git_dir.join(file).exists());
        if let Some((_, what)) = under_way {
            holds.push(format!("{what} under way"));
        }
        let staged = git.bytes(tree, &["ls-files", "--stage", "-z"], None)?;
        if fields(&staged).any(|entry| entry.starts_with(LINKS_A_COMMIT)) {
            holds.push(String::from(
                "submodules, whose own commits may be nowhere else",
            ));
        }
        let within: Vec<&Path> = self
            .entries
            .iter()
            .map(|other| other.path.as_path())
            .filter(|other| *other != tree && other.starts_with(tree))
            .collect();
        if !within.is_empty() {
            let named: Vec<String> = within
                .iter()
                .map(|other| other.display().to_string())
                .collect();
            holds.push(format!("other work trees: {}", some_of(&named)));
        }
        Ok(HeldByGit {
            uncommitted,
            holds,
            within,
        })
    }

    fn last_session(&self, tree: &Path) -> Option<SessionInTree> {
        self.sessions
            .iter()
            .filter(|session| real(&session.checkout).starts_with(tree))
            .filter(|session| !self.is_in_a_tree_within(tree, &real(&session.checkout)))
            .map(|session| SessionInTree {
                app: session.app.clone(),
                session: session.session.clone(),
                last_heard: session
                    .ended_at
                    .max(Some(session.seen_at))
                    .unwrap_or_default(),
                open: session.state == State::Open
                    && session.process.as_ref().is_none_or(Process::still_runs),
            })
            .max_by_key(|session| (session.open, session.last_heard))
    }

    fn is_in_a_tree_within(&self, tree: &Path, folder: &Path) -> bool {
        self.entries.iter().any(|other| {
            other.path != tree && other.path.starts_with(tree) && folder.starts_with(&other.path)
        })
    }

    fn process_in(&self, tree: &Path) -> Option<LeftAlone> {
        let (pid, _) = self
            .folders
            .iter()
            .find(|(_, folder)| folder.starts_with(tree))?;
        let command = self
            .processes
            .iter()
            .find(|listed| listed.process.pid == *pid)
            .map(|listed| listed.command.chars().take(COMMAND_SHOWN_CHARS).collect())
            .unwrap_or_default();
        Some(LeftAlone::Process { pid: *pid, command })
    }
}

fn is_of_wf(state_dir: &Path, tree: &Path) -> bool {
    tree.starts_with(real(state_dir))
        || tree
            .ancestors()
            .skip(1)
            .any(|above| above.join(TREES_LOCK).is_file())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedTree {
    pub path: PathBuf,
    pub commit: Option<String>,
    pub branch: Option<String>,
    pub is_main: bool,
    pub is_bare: bool,
    pub is_gone: bool,
    pub is_of_wf: bool,
}

pub fn listed_trees(root: &Path, state_dir: &Path) -> Result<Vec<ListedTree>, Error> {
    let held = hold_trees(state_dir)?;
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let listed = git.bytes(root, &["worktree", "list", "--porcelain", "-z"], None)?;
    drop(held);
    Ok(entries(&listed)
        .into_iter()
        .map(|entry| ListedTree {
            is_gone: is_gone(&entry.path),
            is_of_wf: !entry.is_main && is_of_wf(state_dir, &entry.path),
            path: entry.path,
            commit: entry.head,
            branch: entry.branch,
            is_main: entry.is_main,
            is_bare: entry.is_bare,
        })
        .collect())
}

fn entries(listed: &[u8]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    for field in fields(listed) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            entries.push(Entry {
                path: real(Path::new(OsStr::from_bytes(path))),
                is_main: entries.is_empty(),
                ..Entry::default()
            });
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            continue;
        };
        let field = String::from_utf8_lossy(field);
        let (name, value) = field.split_once(' ').unwrap_or((&field, ""));
        match name {
            "HEAD" if value.bytes().any(|digit| digit != b'0') => {
                entry.head = Some(value.to_owned());
            }
            "branch" => entry.branch = Some(plain(value).to_owned()),
            "locked" => entry.locked = Some(value.to_owned()),
            "bare" => entry.is_bare = true,
            _ => {}
        }
    }
    entries
}

fn fields(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
}

fn plain(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name)
}

fn is_gone(tree: &Path) -> bool {
    matches!(tree.symlink_metadata(), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

fn made_at(tree: &Path) -> Option<Timestamp> {
    let written = tree.join(".git").symlink_metadata().ok()?.modified().ok()?;
    Timestamp::try_from(written).ok()
}

fn common_dir(git: &Git<'_>, dir: &Path) -> Result<PathBuf, Error> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    Ok(real(Path::new(&git.run(dir, &args)?)))
}

fn uncommitted(git: &Git<'_>, tree: &Path) -> Result<Vec<String>, Error> {
    let args = [
        "--no-optional-locks",
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    Ok(fields(&git.bytes(tree, &args, None)?)
        .filter_map(|entry| entry.get(3..))
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

fn not_looked_at_by_git(git: &Git<'_>, tree: &Path) -> Result<Vec<String>, Error> {
    Ok(fields(&git.bytes(tree, &["ls-files", "-v", "-z"], None)?)
        .filter(|entry| {
            entry
                .first()
                .is_some_and(|tag| *tag == NOT_LOOKED_AT_BY_GIT || tag.is_ascii_lowercase())
        })
        .filter_map(|entry| entry.get(2..))
        .filter(|name| {
            tree.join(OsStr::from_bytes(name))
                .symlink_metadata()
                .is_ok()
        })
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

fn within_tree(path: &Path, tree: &Path) -> String {
    path.strip_prefix(tree)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn shown(ignored: &IgnoredFiles, tree: &Path) -> Vec<IgnoredPath> {
    ignored
        .paths()
        .iter()
        .map(|path| IgnoredPath {
            path: within_tree(path, tree),
            bytes: DiskWalk::default().measure(path).bytes,
        })
        .collect()
}

fn some_of(names: &[String]) -> String {
    let more = names.len().saturating_sub(NAMED_AT_MOST);
    let named = names[..names.len() - more].join(", ");
    if more > 0 {
        format!("{named} and {more} more")
    } else {
        named
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_made_while_the_trees_are_cleaned_keeps_its_tree() {
        let held = tempfile::tempdir().unwrap();
        let base = held.path().canonicalize().unwrap();
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        let commit = [
            &crate::AUTHOR[..],
            &["commit", "-q", "--allow-empty", "-m", "one"],
        ]
        .concat();
        git.run(&base, &["init", "-q", "-b", "main", "checkout"])
            .unwrap();
        let (root, path) = (base.join("checkout"), base.join("late"));
        git.run(&root, &commit).unwrap();
        git.run(&root, &["worktree", "add", "-q", "--detach", "../late"])
            .unwrap();
        let state_dir = base.join("state");
        std::fs::create_dir(&state_dir).unwrap();
        let now = Timestamp::UNIX_EPOCH;
        let trees = Trees {
            store: &Store::open(&state_dir.join("state.db"), uuid::Uuid::from_u128(1)).unwrap(),
            state_dir: &state_dir,
            repo: &Repo::new(&root),
            made_again: None,
            git_limit: crate::DEFAULT_GIT_LIMIT,
            now,
        };
        let listed = trees.list().unwrap();
        let tree = listed.into_iter().find(|tree| tree.path == path).unwrap();
        assert_eq!(tree.fate, TreeFate::Goes);
        git.run(&path, &commit).unwrap();
        let done = trees.cleaned(tree);
        assert!(!done.removed && path.exists(), "{done:?}");
        assert!(done.tree.holds[0].contains("on no branch"), "{done:?}");
    }
}
