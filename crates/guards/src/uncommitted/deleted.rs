use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::report::shell::git::{Act, Checkout, Does, PushedRef, RefChange, with_home};
use wf::report::shell::{Ran, in_the_checkout_around};

use super::committed::{CommittedFirst, On};
use super::on_the_default::{Default as DefaultBranch, told_of_changes_found_there};
use super::{FILLED_IN_BY_THE_SHELL, Flags, is_one_of, may_have, readings};
use crate::forced_push::clone::{BRANCHES, CloneHere, REMOTE_BRANCHES, USUAL_DEFAULTS};
use crate::git::{Git, fields, git_folder_of, path_of, what_git_would_do};
use crate::git_words::subcommand;
use crate::kept::Branch;

const GIVEN_WITH_D: &str = "dDrfqv";
const PUT_IN_BY_XARGS_OR_FIND: &str = "{}";
const HEAD: &str = "HEAD";
const TAGS: &str = "refs/tags/";
const GIT_FOLDER: &str = ".git";
const LINKS_A_COMMIT: &[u8] = b"160000 ";
const COMMIT: &str = "commit";
const TAG: &str = "tag";
const THE_BRANCH_BEFORE: &str = "@{-1}";
const NAMES_AN_EARLIER_BRANCH: &str = "@{";
const WHEN_THE_FOLDER_NAMES_NO_BRANCH: &str = "kept";
const UNKNOWN_TREE: &str =
    "its text does not say which work trees it removes, so their uncommitted files are in no copy";
const UNKNOWN_REF: &str =
    "its text does not say which remote branches or refs it deletes, so their commits are not kept";

pub fn deletes(ran: &Ran) -> bool {
    readings(ran)
        .into_iter()
        .filter_map(subcommand)
        .any(|(name, args)| {
            let flags = Flags(args);
            match name {
                "branch" => flags.long("--de") || flags.before_the_dashes().any(is_a_deleting_flag),
                "push" => {
                    flags.short('d') || flags.long("--de") || args.iter().any(|arg| is_emptied(arg))
                }
                "update-ref" => flags.short('d'),
                "worktree" => names_of_removed_trees(args).is_some(),
                _ => false,
            }
        })
}

pub fn deletes_a_tag(ran: &Ran) -> bool {
    is_one_of(ran, &["tag"]) && may_have(ran, |flags| flags.short('d') || flags.long("--de"))
}

fn is_a_deleting_flag(word: &str) -> bool {
    word.strip_prefix('-').is_some_and(|letters| {
        letters.contains(['d', 'D']) && letters.chars().all(|letter| GIVEN_WITH_D.contains(letter))
    })
}

fn is_put_in_later(name: &str) -> bool {
    name.contains(PUT_IN_BY_XARGS_OR_FIND)
}

pub fn checks_that_it_is_merged(ran: &Ran) -> bool {
    is_one_of(ran, &["branch"])
        && !may_have(ran, |flags| {
            flags.short('D')
                || flags.short('f')
                || flags.short('r')
                || flags.long("--forc")
                || flags.long("--r")
        })
}

fn of_remotes(ran: &Ran) -> bool {
    may_have(ran, |flags| flags.short('r') || flags.long("--r"))
}

fn is_emptied(refspec: &str) -> bool {
    let plain = refspec.strip_prefix('+').unwrap_or(refspec);
    plain.len() > 1 && plain.starts_with(':')
}

fn names_of_removed_trees(args: &[String]) -> Option<Vec<&str>> {
    let mut words = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'));
    (words.next() == Some("remove")).then(|| words.collect())
}

pub fn folder_git_starts_in(ran: &Ran, folder: &Path) -> PathBuf {
    let args = with_home(&ran.args, std::env::home_dir().as_deref());
    let mut there = folder.to_owned();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-C" => {
                if let Some(to) = words.next() {
                    there = in_the_checkout_around(&there, to).unwrap_or_else(|| there.join(to));
                }
            }
            "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            | "--attr-source" => {
                words.next();
            }
            flag if flag.starts_with('-') => {}
            _ => break,
        }
    }
    there
}

#[derive(Default)]
pub struct Taken {
    pub refs: BTreeSet<String>,
    pub any_branch_but: Option<Vec<String>>,
    pub trees: BTreeSet<PathBuf>,
    pub leaves_what_is_checked_out: bool,
}

impl Taken {
    pub fn takes_a_branch(&self) -> bool {
        self.any_branch_but.is_some() || self.refs.iter().any(|full| full.starts_with(BRANCHES))
    }

    pub fn may_take_a_commit(&self) -> bool {
        self.takes_a_branch() || !self.trees.is_empty()
    }
}

#[derive(Default)]
pub struct Deleted(BTreeMap<PathBuf, DeletedHere>);

struct DeletedHere {
    trees: Vec<Tree>,
    refs: BTreeSet<String>,
    removed: BTreeMap<usize, Removes>,
    may_delete_any_branch: bool,
    not_known: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Removes {
    OnlyIfClean,
    WithItsFiles,
}

struct Tree {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
}

pub struct LostCommits {
    pub place: PathBuf,
    pub count: usize,
    pub tips: Vec<String>,
    pub branches: Vec<Branch>,
}

pub struct LostTree {
    pub path: PathBuf,
    pub files: Vec<PathBuf>,
    pub untracked: Vec<PathBuf>,
    pub lost_with_it: Vec<String>,
    pub ignored: Vec<String>,
    pub commits: Option<LostCommits>,
    pub made_again_with: String,
}

pub struct LostHere {
    pub trees: Vec<LostTree>,
    pub commits: Option<LostCommits>,
    pub not_known: BTreeSet<String>,
    defaults: Vec<DefaultBranch>,
}

impl LostHere {
    pub fn told_of_changes_on_the_default(&self, commits: &LostCommits) -> String {
        told_of_changes_found_there(&commits.place, &self.defaults, &commits.branches)
    }
}

impl Deleted {
    pub fn add(
        &mut self,
        ran: &Ran,
        folder: &Path,
        first: &CommittedFirst,
    ) -> anyhow::Result<Option<Taken>> {
        let is_unclear = ran.args != ran.args_as_sh_splits_them
            || ran
                .args
                .iter()
                .any(|arg| arg.contains(FILLED_IN_BY_THE_SHELL));
        let mut taken = Taken {
            leaves_what_is_checked_out: is_one_of(ran, &["branch"]),
            ..Taken::default()
        };
        let Some(call) = what_git_would_do(ran, folder)? else {
            return Ok(Some(taken));
        };
        let Some(Checkout {
            git_dir, work_tree, ..
        }) = call.checkout
        else {
            return Ok((!is_unclear).then_some(taken));
        };
        let place = work_tree.unwrap_or(git_dir);
        let shared = git_folder_of(&place, "--git-common-dir")?;
        if !self.0.contains_key(&shared) {
            let here = DeletedHere::around(&place)?;
            self.0.insert(shared.clone(), here);
        }
        let Some(here) = self.0.get_mut(&shared) else {
            return Ok(Some(taken));
        };
        if is_one_of(ran, &["worktree"]) {
            taken.trees = here.add_trees(ran, &folder_git_starts_in(ran, folder), is_unclear);
            return Ok(Some(taken));
        }
        let mut is_unknown = false;
        match call.does {
            Does::Acts(acts) => {
                for act in acts {
                    match act {
                        Act::DeletesRefs { refs }
                            if refs.iter().any(|name| is_put_in_later(name)) =>
                        {
                            is_unknown = true;
                        }
                        Act::DeletesRefs { refs } => {
                            taken.refs.extend(here.add_refs(ran, &place, refs, first)?);
                        }
                        Act::Pushes(push)
                            if push
                                .refs
                                .iter()
                                .any(|to| is_put_in_later(&to.on_the_remote)) =>
                        {
                            is_unknown = true;
                        }
                        Act::Pushes(push) => {
                            here.add_pushed(&place, &push.remote, &push.refs)?;
                        }
                        _ => {}
                    }
                }
            }
            Does::OnlyReads => {}
            _ => is_unknown = true,
        }
        if is_unknown {
            here.add_unknown(ran);
            if is_one_of(ran, &["update-ref"]) || (is_one_of(ran, &["branch"]) && !of_remotes(ran))
            {
                taken.any_branch_but = Some(default_names(&CloneHere { folder: &place })?);
            }
        }
        if checks_that_it_is_merged(ran) {
            return Ok(Some(Taken::default()));
        }
        Ok(Some(taken))
    }

    pub fn lost(
        self,
        copied_anyway: &BTreeSet<PathBuf>,
    ) -> impl Iterator<Item = anyhow::Result<LostHere>> {
        self.0.into_values().map(|here| here.lost(copied_anyway))
    }
}

impl DeletedHere {
    fn around(place: &Path) -> anyhow::Result<DeletedHere> {
        Ok(DeletedHere {
            trees: trees(place)?,
            refs: BTreeSet::new(),
            removed: BTreeMap::new(),
            may_delete_any_branch: false,
            not_known: BTreeSet::new(),
        })
    }

    fn add_trees(&mut self, ran: &Ran, from: &Path, is_unclear: bool) -> BTreeSet<PathBuf> {
        let mut paths = BTreeSet::new();
        let named = subcommand(&ran.args)
            .and_then(|(_, args)| names_of_removed_trees(args))
            .unwrap_or_default();
        if is_unclear || named.is_empty() {
            for at in 1..self.trees.len() {
                self.removed.entry(at).or_insert(Removes::OnlyIfClean);
                self.not_known.insert(UNKNOWN_TREE.to_owned());
                paths.insert(self.trees[at].path.clone());
            }
            return paths;
        }
        let removes = if may_have(ran, |flags| flags.short('f') || flags.long("--f")) {
            Removes::WithItsFiles
        } else {
            Removes::OnlyIfClean
        };
        for name in named {
            if let Some(at) = self.tree_called(name, from).filter(|at| *at > 0) {
                let how = self.removed.entry(at).or_insert(removes);
                *how = removes.max(*how);
                paths.insert(self.trees[at].path.clone());
            }
        }
        paths
    }

    fn tree_called(&self, name: &str, from: &Path) -> Option<usize> {
        let name = name.trim_end_matches('/');
        let mut ending = (0..self.trees.len()).filter(|at| self.trees[*at].path.ends_with(name));
        if let (Some(only), None) = (ending.next(), ending.next()) {
            return Some(only);
        }
        let named = with_home(&[name.to_owned()], std::env::home_dir().as_deref()).concat();
        let named = in_the_checkout_around(from, &named).unwrap_or_else(|| from.join(named));
        let named = wf::guard::where_it_is_or_would_be(&named);
        self.trees.iter().position(|tree| tree.path == named)
    }

    fn add_unknown(&mut self, ran: &Ran) {
        if is_one_of(ran, &["tag"]) || checks_that_it_is_merged(ran) {
            return;
        }
        if is_one_of(ran, &["branch"]) && !of_remotes(ran) {
            self.may_delete_any_branch = true;
        } else {
            self.not_known.insert(UNKNOWN_REF.to_owned());
        }
    }

    fn add_refs(
        &mut self,
        ran: &Ran,
        place: &Path,
        refs: Vec<String>,
        first: &CommittedFirst,
    ) -> anyhow::Result<Vec<String>> {
        let is_checked_by_git = checks_that_it_is_merged(ran);
        let follows_a_symbolic_name =
            is_one_of(ran, &["update-ref"]) && !may_have(ran, |flags| flags.long("--no-d"));
        let clone = CloneHere { folder: place };
        let mut added = Vec::new();
        for named in refs {
            let short = named.strip_prefix(BRANCHES).unwrap_or(&named);
            let full = if short == THE_BRANCH_BEFORE
                && let Some(On::Branch(before)) = first.what_was_checked_out_before(place)
            {
                before.clone()
            } else if short.contains(NAMES_AN_EARLIER_BRANCH) {
                clone.ref_called(short).ok().flatten().unwrap_or(named)
            } else if follows_a_symbolic_name {
                match first.what_head_names(place).filter(|_| named == HEAD) {
                    Some(On::Branch(now)) => now.clone(),
                    Some(_) => named,
                    None => stands_for(&clone, &named).unwrap_or(named),
                }
            } else {
                named
            };
            if !(is_checked_by_git && would_git_keep(&clone, &full)?) {
                self.refs.insert(full.clone());
                added.push(full);
            }
        }
        Ok(added)
    }

    fn add_pushed(&mut self, place: &Path, remote: &str, refs: &[PushedRef]) -> anyhow::Result<()> {
        let clone = CloneHere { folder: place };
        let deleted = refs.iter().filter(|to| to.change == RefChange::Deletes);
        for named in deleted.map(|to| &to.on_the_remote) {
            let Some(branch) = named.strip_prefix(BRANCHES) else {
                continue;
            };
            let mut is_known = clone.commit(named)?.is_some();
            for remote in clone.remotes_at(remote)? {
                if let Some(tracked) = clone.tracked(&remote, named)? {
                    self.refs.insert(tracked.full_name);
                    is_known = true;
                }
            }
            if !is_known {
                self.not_known.insert(format!(
                    "no commit of {branch} was fetched from {remote} here, so what it holds is not known"
                ));
            }
        }
        Ok(())
    }

    fn lost(mut self, copied_anyway: &BTreeSet<PathBuf>) -> anyhow::Result<LostHere> {
        let place = match self.trees.first() {
            Some(main) => main.path.clone(),
            None => anyhow::bail!("git lists no work tree"),
        };
        let clone = CloneHere { folder: &place };
        let every = refs(&clone)?;
        let names = default_names(&clone)?;
        if self.may_delete_any_branch {
            let branches = every.keys().filter(|full| {
                full.strip_prefix(BRANCHES)
                    .is_some_and(|name| !names.iter().any(|default| default == name))
            });
            self.refs.extend(branches.cloned());
        }
        let held: Vec<&String> = every
            .iter()
            .filter(|(full, _)| !self.refs.contains(*full))
            .map(|(_, commit)| commit)
            .collect();
        let removed: Vec<(&Tree, Removes)> = self
            .removed
            .iter()
            .map(|(at, removes)| (&self.trees[*at], *removes))
            .collect();
        let deleted: Vec<(&String, &String)> = self
            .refs
            .iter()
            .filter_map(|full| Some((full, every.get(full)?)))
            .collect();
        let tips: Vec<&String> = deleted
            .iter()
            .map(|(_, commit)| *commit)
            .chain(removed.iter().filter_map(|(tree, _)| tree.head.as_ref()))
            .collect();
        let only_here = OnlyHere {
            clone: &clone,
            commits: held_by_none_of(&clone, &tips, &held)?,
            held: &held,
        };

        let mut branches = only_here.of_refs(&deleted)?;
        let mut trees = Vec::new();
        for (tree, removes) in removed {
            let found = match removes {
                Removes::WithItsFiles if tree.path.is_dir() => files_in(&tree.path)?,
                _ => FilesIn::default(),
            };
            let head = tree
                .head
                .as_ref()
                .filter(|head| only_here.commits.contains(*head));
            if found.is_nothing() && !copied_anyway.contains(&tree.path) {
                if let Some(head) = head
                    && !branches.iter().any(|branch| branch.commit == *head)
                {
                    branches.push(branch_for(&clone, tree, head)?);
                }
            } else {
                trees.push((tree, found, head));
            }
        }
        let commits = only_here.kept_with(branches)?;
        let tips = commits.as_ref().map_or(&[][..], |commits| &commits.tips);
        let trees = trees
            .into_iter()
            .map(|(tree, found, head)| {
                let commits = match head {
                    Some(head) if !holds(&clone, tips, head)? => {
                        only_here.kept_with(vec![branch_for(&clone, tree, head)?])?
                    }
                    _ => None,
                };
                Ok(LostTree {
                    made_again_with: self.makes_again(tree, &place),
                    path: tree.path.clone(),
                    files: found.files,
                    untracked: found.untracked,
                    lost_with_it: found.lost_with_it,
                    ignored: found.ignored,
                    commits,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let defaults = names
            .iter()
            .flat_map(|name| {
                every.iter().filter(move |(full, _)| {
                    full.strip_prefix(BRANCHES) == Some(name)
                        || of_a_remote(full).is_some_and(|branch| branch == name)
                })
            })
            .filter(|(full, _)| !self.refs.contains(*full))
            .map(|(full, tip)| DefaultBranch {
                shown: [BRANCHES, REMOTE_BRANCHES]
                    .iter()
                    .find_map(|kind| full.strip_prefix(kind))
                    .unwrap_or(full)
                    .to_owned(),
                tip: tip.clone(),
            })
            .collect();
        Ok(LostHere {
            trees,
            commits,
            not_known: self.not_known,
            defaults,
        })
    }

    fn makes_again(&self, tree: &Tree, main: &Path) -> String {
        let path = tree.path.to_string_lossy();
        let main = main.to_string_lossy();
        let mut words = vec!["git", "-C", &main, "worktree", "add"];
        let branch = tree.branch.as_deref();
        let short = branch.map(|full| full.strip_prefix(BRANCHES).unwrap_or(full));
        match (short, &tree.head) {
            (Some(short), None) => words.extend(["--orphan", "-b", short, &path]),
            (Some(short), Some(_)) if !branch.is_some_and(|full| self.refs.contains(full)) => {
                words.extend([path.as_ref(), short]);
            }
            (_, Some(head)) => words.extend(["--detach", &path, head]),
            (None, None) => words.extend(["--detach", &path]),
        }
        let words: Vec<String> = words.into_iter().map(str::to_owned).collect();
        wf::shell_join(&words)
    }
}

struct OnlyHere<'a> {
    clone: &'a CloneHere<'a>,
    commits: BTreeSet<String>,
    held: &'a [&'a String],
}

impl OnlyHere<'_> {
    fn of_refs(&self, deleted: &[(&String, &String)]) -> anyhow::Result<Vec<Branch>> {
        let mut found: Vec<Branch> = Vec::new();
        for (full, commit) in deleted {
            let name = full.strip_prefix(BRANCHES).or_else(|| of_a_remote(full));
            let Some(name) = name.filter(|_| self.commits.contains(*commit)) else {
                continue;
            };
            let same_name = found.iter().filter(|branch| branch.name == name);
            let tips: Vec<String> = same_name.map(|branch| branch.commit.clone()).collect();
            if !holds(self.clone, &tips, commit)? {
                found.push(Branch {
                    name: name.to_owned(),
                    commit: (*commit).clone(),
                });
            }
        }
        Ok(found)
    }

    fn kept_with(&self, branches: Vec<Branch>) -> anyhow::Result<Option<LostCommits>> {
        let commits: BTreeSet<&String> = branches.iter().map(|branch| &branch.commit).collect();
        let commits: Vec<&String> = commits.into_iter().collect();
        if commits.is_empty() {
            return Ok(None);
        }
        let mut asked = vec!["merge-base", "--independent"];
        asked.extend(commits.iter().map(|commit| commit.as_str()));
        let tips = self.clone.git(&asked).text()?;
        Ok(Some(LostCommits {
            place: self.clone.folder.to_owned(),
            count: held_by_none_of(self.clone, &commits, self.held)?.len(),
            tips: tips.lines().map(str::to_owned).collect(),
            branches,
        }))
    }
}

fn holds(clone: &CloneHere<'_>, tips: &[String], commit: &str) -> anyhow::Result<bool> {
    for tip in tips {
        let asked = ["merge-base", "--is-ancestor", commit, tip];
        if clone.git(&asked).bytes_or_none_at_exit_1()?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn stands_for(clone: &CloneHere<'_>, named: &str) -> Option<String> {
    let full = clone.git(&["symbolic-ref", "--quiet", named]).text().ok()?;
    (!full.is_empty()).then_some(full)
}

fn would_git_keep(clone: &CloneHere<'_>, full: &str) -> anyhow::Result<bool> {
    if !full.starts_with(BRANCHES) {
        return Ok(false);
    }
    let Some(tip) = clone.commit(full)? else {
        return Ok(false);
    };
    let upstream = clone
        .git(&["for-each-ref", "--format=%(upstream)", full])
        .text()?;
    let upstream = if upstream.is_empty() {
        None
    } else {
        clone.commit(&upstream)?
    };
    let merged_into = match upstream {
        Some(upstream) => Some(upstream),
        None => clone.commit("HEAD")?,
    };
    Ok(!holds(
        clone,
        &merged_into.into_iter().collect::<Vec<_>>(),
        &tip,
    )?)
}

fn of_a_remote(full: &str) -> Option<&str> {
    let (_, branch) = full.strip_prefix(REMOTE_BRANCHES)?.split_once('/')?;
    Some(branch)
}

fn branch_for(clone: &CloneHere<'_>, tree: &Tree, head: &str) -> anyhow::Result<Branch> {
    let folder = tree.path.file_name().unwrap_or_default().to_string_lossy();
    let name = folder.trim_start_matches('-');
    let asked = ["check-ref-format", &format!("{BRANCHES}{name}")];
    let is_allowed = clone.git(&asked).bytes_or_none_at_exit_1()?.is_some();
    let name = if is_allowed {
        name
    } else {
        WHEN_THE_FOLDER_NAMES_NO_BRANCH
    };
    Ok(Branch {
        name: name.to_owned(),
        commit: head.to_owned(),
    })
}

fn held_by_none_of(
    clone: &CloneHere<'_>,
    tips: &[&String],
    held: &[&String],
) -> anyhow::Result<BTreeSet<String>> {
    if tips.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut revisions = String::new();
    for tip in tips {
        revisions.push_str(&format!("{tip}\n"));
    }
    for commit in held {
        revisions.push_str(&format!("^{commit}\n"));
    }
    let answer = clone
        .git(&["rev-list", "--stdin"])
        .told(revisions.as_bytes())?
        .text()?;
    Ok(answer.lines().map(str::to_owned).collect())
}

fn refs(clone: &CloneHere<'_>) -> anyhow::Result<BTreeMap<String, String>> {
    let format =
        "--format=%(objecttype) %(objectname) %(*objecttype) %(*objectname) %(symref) %(refname)";
    let listed = clone
        .git(&["for-each-ref", format, BRANCHES, REMOTE_BRANCHES, TAGS])
        .text()?;
    Ok(listed
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split(' ').collect();
            match parts[..] {
                [COMMIT, commit, "", "", "", full] | [TAG, _, COMMIT, commit, "", full] => {
                    Some((full.to_owned(), commit.to_owned()))
                }
                _ => None,
            }
        })
        .collect())
}

fn default_names(clone: &CloneHere<'_>) -> anyhow::Result<Vec<String>> {
    let told = clone.default_of_each_remote()?;
    Ok(if told.is_empty() {
        USUAL_DEFAULTS.map(str::to_owned).into()
    } else {
        told.into_iter().map(|default| default.branch).collect()
    })
}

fn trees(place: &Path) -> anyhow::Result<Vec<Tree>> {
    let listed = Git::new(place, &["worktree", "list", "--porcelain", "-z"]).bytes()?;
    let mut trees: Vec<Tree> = Vec::new();
    for field in fields(&listed) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            let path = path_of(path);
            trees.push(Tree {
                path: path.canonicalize().unwrap_or(path),
                head: None,
                branch: None,
            });
        } else if let Some(tree) = trees.last_mut() {
            let field = String::from_utf8_lossy(field);
            if let Some(head) = field.strip_prefix("HEAD ") {
                let is_born = head.bytes().any(|digit| digit != b'0');
                tree.head = is_born.then(|| head.to_owned());
            } else if let Some(branch) = field.strip_prefix("branch ") {
                tree.branch = Some(branch.to_owned());
            }
        }
    }
    Ok(trees)
}

#[derive(Default)]
struct FilesIn {
    files: Vec<PathBuf>,
    untracked: Vec<PathBuf>,
    lost_with_it: Vec<String>,
    ignored: Vec<String>,
}

impl FilesIn {
    fn is_nothing(&self) -> bool {
        self.files.is_empty() && self.untracked.is_empty() && self.lost_with_it.is_empty()
    }

    fn add_a_repository(&mut self, top: &Path, path: PathBuf) -> anyhow::Result<()> {
        let mut folders = vec![path];
        while let Some(folder) = folders.pop() {
            let whole = top.join(&folder);
            let cannot_list = || format!("cannot list {}", whole.display());
            for entry in whole.read_dir().with_context(cannot_list)? {
                let entry = entry.with_context(cannot_list)?;
                let path = folder.join(entry.file_name());
                if entry.file_name().eq_ignore_ascii_case(GIT_FOLDER) {
                    self.lost_with_it.push(format!("{}/", path.display()));
                } else if entry.file_type().with_context(cannot_list)?.is_dir() {
                    folders.push(path);
                } else {
                    self.untracked.push(path);
                }
            }
        }
        Ok(())
    }
}

fn files_in(top: &Path) -> anyhow::Result<FilesIn> {
    let mut found = FilesIn::default();
    for path in super::uncommitted(top, "--untracked-files=all")? {
        let there = top.join(&path).symlink_metadata();
        if there.is_ok_and(|there| there.is_dir()) {
            found.add_a_repository(top, path)?;
        } else {
            found.files.push(path);
        }
    }
    found.lost_with_it.sort();
    add_submodules(top, Path::new(""), &mut found.lost_with_it)?;
    let ignored = super::ignored_files(top)?;
    let ignored = ignored.iter();
    found.ignored = ignored
        .map(|path| format!("{} (ignored)", path.display()))
        .collect();
    Ok(found)
}

fn add_submodules(top: &Path, under: &Path, named: &mut Vec<String>) -> anyhow::Result<()> {
    let listed = Git::new(top, &["ls-files", "--stage", "-z"]).bytes()?;
    let links = fields(&listed).filter(|entry| entry.starts_with(LINKS_A_COMMIT));
    let paths: BTreeSet<PathBuf> = links
        .filter_map(|entry| Some(path_of(entry.splitn(2, |byte| *byte == b'\t').nth(1)?)))
        .collect();
    for path in paths {
        let whole = top.join(&path);
        let shown = under.join(&path);
        if whole.join(GIT_FOLDER).symlink_metadata().is_err() {
            continue;
        }
        let work = match work_only_in(&whole) {
            Ok(work) => {
                add_submodules(&whole, &shown, named)?;
                work
            }
            Err(_) => Some(String::from("that git cannot read")),
        };
        if let Some(work) = work {
            named.push(format!("{} (a submodule {work})", shown.display()));
        }
    }
    Ok(())
}

fn work_only_in(submodule: &Path) -> anyhow::Result<Option<String>> {
    anyhow::ensure!(
        os::has_checkout(submodule),
        "the submodule at {} has lost its .git",
        submodule.display()
    );
    let is_changed = !super::uncommitted(submodule, "--untracked-files=all")?.is_empty();
    let on_no_remote = [
        "rev-list",
        "--count",
        "--exclude=refs/tags/*",
        "--all",
        "--not",
        "--remotes",
    ];
    let commits: usize = Git::new(submodule, &on_no_remote).text()?.parse()?;
    let commits = (commits > 0).then(|| {
        format!(
            "with {} on no remote-tracking branch",
            super::in_commits(commits)
        )
    });
    Ok(match (is_changed, commits) {
        (false, None) => None,
        (true, None) => Some(String::from("with uncommitted changes")),
        (false, Some(commits)) => Some(commits),
        (true, Some(commits)) => Some(format!("with uncommitted changes and {commits}")),
    })
}
