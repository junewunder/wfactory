use std::collections::BTreeSet;
use std::path::PathBuf;

use super::look::{
    BRANCHES, Changed, FilesNotInTheTree, Listing, Look, REMOTE_BRANCHES, Restores, Submodules,
    TAGS, Untracked,
};
use super::only_reads::writes_a_file_or_runs_a_program;
use super::{Act, Acts, Cleaning, Stash, push};
use crate::report::shell::options::{Options, Words};

pub(super) type Reader = fn(&Look, &[String]) -> Acts;

const READERS: [(&str, Reader); 15] = [
    ("add", add),
    ("branch", branch),
    ("checkout", checkout),
    ("clean", clean),
    ("commit", commit),
    ("push", push::push),
    ("rebase", rebase),
    ("reset", reset),
    ("restore", restore),
    ("rm", rm),
    ("stage", add),
    ("stash", stash),
    ("switch", switch),
    ("tag", tag),
    ("update-ref", update_ref),
];

pub(super) fn reader_of(name: &str) -> Option<Reader> {
    READERS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, reader)| *reader)
}

const CHECKOUT: Options = Options(&[
    "/b=",
    "/B=",
    "/l",
    "guess",
    "overlay",
    "auto-advance",
    "quiet/q",
    "recurse-submodules?!",
    "progress",
    "merge/m",
    "conflict=",
    "detach/d",
    "track/t?",
    "force/f",
    "orphan=",
    "overwrite-ignore",
    "ignore-other-worktrees",
    "ours/2",
    "theirs/3",
    "patch/p",
    "unified/U=",
    "inter-hunk-context=",
    "ignore-skip-worktree-bits",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);

const SWITCH: Options = Options(&[
    "create/c=",
    "force-create/C=",
    "guess",
    "discard-changes",
    "quiet/q",
    "recurse-submodules?!",
    "progress",
    "merge/m",
    "conflict=",
    "detach/d",
    "track/t?",
    "force/f",
    "orphan=",
    "overwrite-ignore",
    "ignore-other-worktrees",
]);

struct Target {
    to: String,
    commit: String,
}

enum Named {
    Nothing,
    Switch(Target),
    Files {
        from: Option<String>,
        paths: Vec<String>,
    },
}

impl Look {
    fn guesses(&self, name: &str, words: &Words) -> anyhow::Result<Option<Target>> {
        if words.turns_off("guess")
            || name.contains(['*', '?', '[', '\\'])
            || (!words.has("guess") && self.is_turned_off("checkout.guess")?)
        {
            return Ok(None);
        }
        let mut found = Vec::new();
        for remote in self.remotes()? {
            if let Some(commit) = self.commit(&format!("{REMOTE_BRANCHES}{remote}/{name}"))? {
                found.push((remote, commit));
            }
        }
        if found.len() > 1 {
            let preferred = self.setting("checkout.defaultRemote")?;
            found.retain(|(remote, _)| Some(remote) == preferred.as_ref());
        }
        Ok(found.pop().map(|(_, commit)| Target {
            to: name.to_owned(),
            commit,
        }))
    }

    fn target(&self, name: &str, words: &Words) -> anyhow::Result<Option<Target>> {
        let Some(commit) = self.commit(name)? else {
            return Ok(None);
        };
        let full = self.full_name(name)?;
        let after_the_remote = full
            .as_deref()
            .and_then(|full| full.strip_prefix(REMOTE_BRANCHES)?.split_once('/'));
        let to = match (&full, after_the_remote) {
            (_, Some((_, tracked))) if words.has("track") => tracked,
            (Some(full), _) if name == "-" => full.strip_prefix(BRANCHES).unwrap_or(full),
            _ => name,
        };
        Ok(Some(Target {
            to: to.to_owned(),
            commit,
        }))
    }

    fn names_only_head(&self, words: &Words) -> anyhow::Result<Option<Named>> {
        if words.has("detach") {
            Ok(self.target("HEAD", words)?.map(Named::Switch))
        } else {
            Ok(Some(Named::Nothing))
        }
    }

    fn names_for_checkout(&self, words: &Words) -> anyhow::Result<Option<Named>> {
        let patch = words.has("patch");
        let files = |from, paths: &[String]| {
            Ok(Some(Named::Files {
                from,
                paths: paths.to_vec(),
            }))
        };
        if let Some((before, after)) = words.around_the_dashes() {
            return match before {
                [] if after.is_empty() && !patch => self.names_only_head(words),
                [] => files(None, after),
                [one] if after.is_empty() && !patch => {
                    let named = match self.target(one, words)? {
                        Some(target) => Some(target),
                        None => self.guesses(one, words)?,
                    };
                    Ok(named.map(Named::Switch))
                }
                [one] => match self.tree(one)? {
                    Some(tree) => files(Some(tree), after),
                    None => Ok(None),
                },
                _ => Ok(None),
            };
        }
        let Some((first, rest)) = words.operands().split_first() else {
            return if patch {
                files(None, &[])
            } else {
                self.names_only_head(words)
            };
        };
        if let Some(tree) = self.tree(first)? {
            if rest.is_empty() && !patch {
                return Ok(self.target(first, words)?.map(Named::Switch));
            }
            if !rest.is_empty() && self.is_a_file(first) {
                return Ok(None);
            }
            return files(Some(tree), rest);
        }
        if rest.is_empty()
            && !patch
            && let Some(target) = self.guesses(first, words)?
        {
            return Ok((!self.is_a_file(first)).then_some(Named::Switch(target)));
        }
        if self.tracked(words.operands())?.is_empty() {
            return Ok(None);
        }
        files(None, words.operands())
    }

    fn unstaged(&self, paths: &[String]) -> anyhow::Result<Vec<PathBuf>> {
        let changed = self.changes(paths, Untracked::LeftOut, Submodules::LeftOut)?;
        Ok(paths_where(changed, |changed| changed.unstaged))
    }

    fn discards_all_for(&self, commit: &str) -> anyhow::Result<Act> {
        Ok(Act::Discards {
            files: self.lost_to(
                commit,
                &[],
                Restores::WorkTreeAndIndex,
                FilesNotInTheTree::Go,
            )?,
        })
    }

    fn moves(&self, branch: &str, to: &str) -> anyhow::Result<Option<Act>> {
        let full = format!("{BRANCHES}{branch}");
        Ok(match self.commit(&full)? {
            Some(from) if from != to => Some(Act::MovesBranch {
                branch: Some(branch.to_owned()),
                leaves: self.commits(&[&format!("{to}..{from}")])?,
            }),
            _ => None,
        })
    }

    fn switches(&self, target: Target, forced: bool) -> Acts {
        let mut acts = Vec::new();
        if forced {
            acts.push(self.discards_all_for(&target.commit)?);
        }
        acts.push(Act::Switches { to: target.to });
        Ok(Some(acts))
    }

    fn switches_to_a_new_branch(&self, words: &Words, new: &NewBranch<'_>, forced: bool) -> Acts {
        let start = match (words.operands(), new.starts) {
            ([], _) => "HEAD",
            ([start], Starts::AtACommit) => start,
            _ => return Ok(None),
        };
        let commit = self.commit(start)?;
        if commit.is_none() && !words.operands().is_empty() {
            return Ok(None);
        }
        let mut acts = Vec::new();
        if let Some(commit) = &commit {
            if forced {
                acts.push(self.discards_all_for(commit)?);
            }
            if new.may_exist {
                acts.extend(self.moves(new.name, commit)?);
            }
        }
        acts.push(Act::Switches {
            to: new.name.to_owned(),
        });
        Ok(Some(acts))
    }
}

#[derive(Clone, Copy)]
enum Starts {
    AtACommit,
    WithNoCommit,
}

struct NewBranch<'w> {
    name: &'w str,
    may_exist: bool,
    starts: Starts,
}

fn new_branch<'w>(words: &'w Words, creates: &str, resets: &str) -> Option<NewBranch<'w>> {
    let named = |option, may_exist, starts| {
        words.value(option).map(|name| NewBranch {
            name,
            may_exist,
            starts,
        })
    };
    named(creates, false, Starts::AtACommit)
        .or_else(|| named(resets, true, Starts::AtACommit))
        .or_else(|| named("orphan", false, Starts::WithNoCommit))
}

fn paths_of(changed: &[Changed], wanted: impl Fn(&Changed) -> bool) -> Vec<PathBuf> {
    changed
        .iter()
        .filter(|changed| wanted(changed))
        .map(|changed| changed.path.clone())
        .collect()
}

fn paths_where(changed: Vec<Changed>, wanted: impl Fn(&Changed) -> bool) -> Vec<PathBuf> {
    changed
        .into_iter()
        .filter(|changed| wanted(changed))
        .map(|changed| changed.path)
        .collect()
}

fn checkout(look: &Look, args: &[String]) -> Acts {
    let Some(words) = CHECKOUT.read(args) else {
        return Ok(None);
    };
    let forced = words.has("force");
    if let Some(mut new) = new_branch(&words, "b", "B") {
        new.starts = Starts::AtACommit;
        return look.switches_to_a_new_branch(&words, &new, forced);
    }
    match look.names_for_checkout(&words)? {
        None => Ok(None),
        Some(Named::Nothing) if forced => {
            Ok(Some(vec![look.discards_all_for(&look.tree_of_head()?)?]))
        }
        Some(Named::Nothing) => Ok(Some(Vec::new())),
        Some(Named::Switch(target)) => look.switches(target, forced),
        Some(Named::Files { from, paths }) => {
            let files = match from {
                None => look.unstaged(&paths)?,
                Some(tree) => look.lost_to(
                    &tree,
                    &paths,
                    Restores::WorkTreeAndIndex,
                    if words.turns_off("overlay") {
                        FilesNotInTheTree::Go
                    } else {
                        FilesNotInTheTree::Stay
                    },
                )?,
            };
            Ok(Some(vec![Act::Discards { files }]))
        }
    }
}

fn switch(look: &Look, args: &[String]) -> Acts {
    let Some(words) = SWITCH.read(args) else {
        return Ok(None);
    };
    let forced = words.has_any(&["force", "discard-changes"]);
    if let Some(new) = new_branch(&words, "create", "force-create") {
        return look.switches_to_a_new_branch(&words, &new, forced);
    }
    let target = match words.operands() {
        [] if words.has("detach") => look.target("HEAD", &words)?,
        [name] => {
            let Some(target) = look.target(name, &words)? else {
                return match look.guesses(name, &words)? {
                    Some(target) if !words.has("detach") => look.switches(target, forced),
                    _ => Ok(None),
                };
            };
            let is_a_branch = look.commit(&format!("{BRANCHES}{}", target.to))?.is_some();
            (is_a_branch || words.has_any(&["detach", "track"])).then_some(target)
        }
        _ => None,
    };
    match target {
        Some(target) => look.switches(target, forced),
        None => Ok(None),
    }
}

const RESTORE: Options = Options(&[
    "source/s=",
    "staged/S",
    "worktree/W",
    "ignore-unmerged",
    "overlay",
    "quiet/q",
    "recurse-submodules?!",
    "progress",
    "merge/m",
    "conflict=",
    "ours/2",
    "theirs/3",
    "patch/p",
    "unified/U=",
    "inter-hunk-context=",
    "auto-advance",
    "ignore-skip-worktree-bits",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);

fn restore(look: &Look, args: &[String]) -> Acts {
    let Some(words) = RESTORE.read(args) else {
        return Ok(None);
    };
    let paths = words.operands();
    if paths.is_empty() && !words.has("patch") {
        return Ok(None);
    }
    let staged = words.has("staged");
    let from = match words.value("source") {
        Some(source) => match look.tree(source)? {
            Some(tree) => Some(tree),
            None => return Ok(None),
        },
        None if staged => Some(look.tree_of_head()?),
        None => None,
    };
    let files_not_in_the_tree = if words.has("overlay") {
        FilesNotInTheTree::Stay
    } else {
        FilesNotInTheTree::Go
    };
    Ok(Some(vec![match (from, words.has("worktree"), staged) {
        (None, ..) => Act::Discards {
            files: look.unstaged(paths)?,
        },
        (Some(tree), false, true) => Act::Unstages {
            files: look.index_differs_from(&tree, paths)?,
        },
        (Some(tree), _, staged) => Act::Discards {
            files: look.lost_to(
                &tree,
                paths,
                if staged {
                    Restores::WorkTreeAndIndex
                } else {
                    Restores::WorkTree
                },
                files_not_in_the_tree,
            )?,
        },
    }]))
}

const RESET: Options = Options(&[
    "quiet/q",
    "refresh",
    "mixed",
    "soft",
    "hard",
    "merge",
    "keep",
    "recurse-submodules?!",
    "patch/p",
    "auto-advance",
    "unified/U=",
    "inter-hunk-context=",
    "intent-to-add/N",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);
const RESET_MODES: [&str; 5] = ["mixed", "soft", "hard", "merge", "keep"];

fn reset(look: &Look, args: &[String]) -> Acts {
    let Some(words) = RESET.read(args) else {
        return Ok(None);
    };
    let modes: Vec<&str> = RESET_MODES
        .into_iter()
        .filter(|mode| words.has(mode))
        .collect();
    let mode = match modes[..] {
        [] => "mixed",
        [mode] => mode,
        _ => return Ok(None),
    };
    let (revision, paths) = match (words.around_the_dashes(), words.operands()) {
        (Some(([], paths)), _) => (None, paths),
        (Some(([revision], paths)), _) => (Some(revision), paths),
        (Some(_), _) => return Ok(None),
        (None, []) => (None, &[][..]),
        (None, [first, rest @ ..]) => {
            let is_a_revision = if rest.is_empty() {
                look.commit(first)?.is_some()
            } else {
                look.tree(first)?.is_some()
            };
            match (is_a_revision, look.is_a_file(first)) {
                (true, true) => return Ok(None),
                (true, false) => (Some(first), rest),
                (false, _) if look.tracked(words.operands())?.is_empty() => {
                    let staged = look.tree_of_head()?;
                    if look
                        .index_differs_from(&staged, words.operands())?
                        .is_empty()
                    {
                        return Ok(None);
                    }
                    (None, words.operands())
                }
                (false, _) => (None, words.operands()),
            }
        }
    };
    let revision = revision.map_or("HEAD", String::as_str);
    if !paths.is_empty() || words.has("patch") {
        let tree = match look.tree(revision)? {
            Some(tree) => tree,
            None if revision == "HEAD" => look.tree_of_head()?,
            None => return Ok(None),
        };
        return Ok((mode == "mixed").then_some(vec![Act::Unstages {
            files: look.index_differs_from(&tree, paths)?,
        }]));
    }
    reset_the_whole(look, mode, revision)
}

fn reset_the_whole(look: &Look, mode: &str, revision: &str) -> Acts {
    let head = look.commit("HEAD")?;
    let target = match look.commit(revision)? {
        Some(commit) => Some(commit),
        None if revision == "HEAD" => None,
        None => return Ok(None),
    };
    let tree = match &target {
        Some(commit) => commit.clone(),
        None => look.tree_of_head()?,
    };
    let mut acts = Vec::new();
    match mode {
        "soft" => {}
        "hard" => acts.push(look.discards_all_for(&tree)?),
        "merge" => {
            let changed = look.changes(&[], Untracked::LeftOut, Submodules::LeftOut)?;
            acts.push(Act::Discards {
                files: paths_where(changed, |changed| changed.staged),
            });
        }
        _ => acts.push(Act::Unstages {
            files: look.index_differs_from(&look.tree_of_head()?, &[])?,
        }),
    }
    if let (Some(head), Some(target)) = (head, target)
        && head != target
    {
        acts.push(Act::MovesBranch {
            branch: look.branch()?,
            leaves: look.commits(&[&format!("{target}..{head}")])?,
        });
    }
    Ok(Some(acts))
}

const CLEAN: Options = Options(&[
    "quiet/q",
    "dry-run/n",
    "force/f",
    "interactive/i",
    "/d",
    "exclude/e=",
    "/x",
    "/X",
]);

fn clean(look: &Look, args: &[String]) -> Acts {
    let Some(words) = CLEAN.read(args) else {
        return Ok(None);
    };
    if !cleans(look, &words)? {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(vec![Act::RemovesUntracked {
        files: look.would_clean(&what_to_clean(&words), words.operands())?,
    }]))
}

pub(super) fn cleaning(args: &[String]) -> Option<Cleaning> {
    let words = CLEAN.read_as_written(args)?;
    Some(Cleaning {
        paths: words.operands().to_vec(),
        takes_ignored_files: words.has_any(&["x", "X"]),
        goes_into_folders: words.has("d"),
        is_forced: words.has("force") && !words.has("dry-run"),
        spares: words
            .values("exclude")
            .filter(|_| !words.has("X"))
            .map(str::to_owned)
            .collect(),
    })
}

pub(super) fn would_clean_whole(
    look: &Look,
    args: &[String],
    paths: &[String],
) -> anyhow::Result<Listing> {
    match CLEAN.read_as_written(args) {
        Some(words) if cleans(look, &words)? => {
            look.would_clean_whole(&what_to_clean(&words), paths)
        }
        _ => Ok(Listing::default()),
    }
}

fn cleans(look: &Look, words: &Words) -> anyhow::Result<bool> {
    Ok(!words.has("dry-run")
        && (words.has_any(&["force", "interactive"])
            || look.is_turned_off("clean.requireForce")?))
}

fn what_to_clean(words: &Words) -> Vec<&str> {
    let mut options = vec!["--force"; words.times("force")];
    for (name, given) in [("d", "-d"), ("x", "-x"), ("X", "-X")] {
        if words.has(name) {
            options.push(given);
        }
    }
    for pattern in words.values("exclude") {
        options.extend(["-e", pattern]);
    }
    options
}

const ADD: Options = Options(&[
    "dry-run/n",
    "verbose/v",
    "interactive/i",
    "patch/p",
    "auto-advance",
    "unified/U=",
    "inter-hunk-context=",
    "edit/e",
    "force/f",
    "update/u",
    "renormalize!",
    "resolved!",
    "intent-to-add/N",
    "all/A",
    "ignore-removal",
    "refresh!",
    "ignore-errors",
    "ignore-missing",
    "sparse",
    "chmod=!",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);

fn add(look: &Look, args: &[String]) -> Acts {
    let Some(words) = ADD.read(args) else {
        return Ok(None);
    };
    let paths = words.operands();
    let picks = words.has_any(&["patch", "edit", "interactive"]);
    let names_nothing = paths.is_empty() && !picks && !words.has_any(&["all", "update"]);
    if words.has("dry-run") || names_nothing {
        return Ok(Some(Vec::new()));
    }
    let only_tracked = words.has_any(&["update", "patch", "edit"]);
    let leaves_removals = words.has("ignore-removal") || words.turns_off("all");
    let changed = look.changes(
        paths,
        if only_tracked {
            Untracked::LeftOut
        } else {
            Untracked::Listed
        },
        Submodules::WhenTheirCommitMoved,
    )?;
    let mut files = paths_of(&changed, |changed| {
        (changed.unstaged || changed.untracked) && !(leaves_removals && changed.deleted)
    });
    let already_staged = paths_of(&changed, |changed| {
        changed.staged && !changed.unstaged && !(only_tracked && changed.added)
    });
    let mut untracked = paths_where(changed, |changed| changed.untracked);
    if words.has("force") && !only_tracked {
        let ignored = look.ignored(paths)?;
        untracked.extend(ignored.iter().cloned());
        files.extend(ignored);
    }
    Ok(Some(vec![Act::Stages {
        files,
        already_staged,
        untracked,
    }]))
}

const RM: Options = Options(&[
    "dry-run/n",
    "quiet/q",
    "cached",
    "force/f",
    "/r",
    "ignore-unmatch",
    "sparse",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);

fn rm(look: &Look, args: &[String]) -> Acts {
    let Some(words) = RM.read(args) else {
        return Ok(None);
    };
    let paths = words.operands();
    if paths.is_empty() {
        return Ok(None);
    }
    if words.has("dry-run") {
        return Ok(Some(Vec::new()));
    }
    let mut acts = Vec::new();
    if words.has("force") && !words.has("cached") {
        let changed = look.changes(paths, Untracked::LeftOut, Submodules::LeftOut)?;
        acts.push(Act::Discards {
            files: paths_where(changed, |_| true),
        });
    }
    acts.push(Act::Stages {
        files: look.tracked(paths)?,
        already_staged: Vec::new(),
        untracked: Vec::new(),
    });
    Ok(Some(acts))
}

const COMMIT: Options = Options(&[
    "quiet/q",
    "verbose/v",
    "file/F=",
    "author=",
    "date=",
    "message/m=",
    "reedit-message/c=",
    "reuse-message/C=",
    "fixup=",
    "squash=",
    "reset-author",
    "trailer=",
    "signoff/s",
    "template/t=",
    "edit/e",
    "cleanup=",
    "status",
    "gpg-sign/S?",
    "all/a",
    "include/i",
    "interactive",
    "patch/p",
    "auto-advance",
    "unified/U=",
    "inter-hunk-context=",
    "only/o",
    "no-verify/n",
    "dry-run",
    "short",
    "branch",
    "ahead-behind",
    "porcelain",
    "long",
    "null/z",
    "amend",
    "no-post-rewrite",
    "untracked-files/u?",
    "allow-empty",
    "allow-empty-message",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);

fn commit(look: &Look, args: &[String]) -> Acts {
    let Some(words) = COMMIT.read(args) else {
        return Ok(None);
    };
    if words.has_any(&["dry-run", "short", "porcelain", "long", "null"]) {
        return Ok(Some(Vec::new()));
    }
    let paths = words.operands();
    let changes = |paths| look.changes(paths, Untracked::LeftOut, Submodules::WhenTheirCommitMoved);
    let mut files = BTreeSet::new();
    let mut only_as_staged = BTreeSet::new();
    if paths.is_empty() || words.has("include") {
        let takes_every_change = words.has_any(&["all", "patch", "interactive"]);
        for changed in changes(&[])? {
            if changed.staged && (changed.added || !takes_every_change) {
                only_as_staged.insert(changed.path.clone());
            }
            if changed.staged || takes_every_change {
                files.insert(changed.path);
            }
        }
    }
    if !paths.is_empty() {
        for changed in changes(paths)? {
            if changed.added {
                only_as_staged.insert(changed.path.clone());
            } else {
                only_as_staged.remove(&changed.path);
            }
            files.insert(changed.path);
        }
    }
    let mut acts = Vec::new();
    if words.has("amend") {
        acts.push(Act::Rewrites {
            commits: look.commits(&["--max-count=1", "HEAD"])?,
        });
    }
    acts.push(Act::Commits {
        files: files.into_iter().collect(),
        only_as_staged: only_as_staged.into_iter().collect(),
    });
    Ok(Some(acts))
}

const REBASE: Options = Options(&[
    "onto=",
    "keep-base",
    "no-verify",
    "quiet/q",
    "verbose/v",
    "no-stat/n",
    "trailer=",
    "signoff",
    "committer-date-is-author-date",
    "reset-author-date",
    "ignore-date",
    "/C=",
    "ignore-whitespace",
    "whitespace=",
    "force-rebase/f",
    "no-ff",
    "continue!",
    "skip!",
    "abort!",
    "quit!",
    "edit-todo!",
    "show-current-patch!",
    "apply",
    "merge/m",
    "interactive/i",
    "rerere-autoupdate",
    "empty=",
    "autosquash",
    "update-refs",
    "gpg-sign/S?",
    "autostash",
    "exec/x=",
    "rebase-merges/r?",
    "fork-point",
    "strategy/s=",
    "strategy-option/X=",
    "root!",
    "reschedule-failed-exec",
    "reapply-cherry-picks",
]);
const REBASE_LEAVES_WHAT_IS_IN_PLACE: [&str; 6] = [
    "quiet",
    "verbose",
    "no-stat",
    "no-verify",
    "autostash",
    "merge",
];

fn rebase(look: &Look, args: &[String]) -> Acts {
    let Some(words) = REBASE.read(args) else {
        return Ok(None);
    };
    let (upstream, switches_to) = match words.operands() {
        [] => ("@{upstream}", None),
        [upstream] => (upstream.as_str(), None),
        [upstream, branch] => (upstream.as_str(), Some(branch.as_str())),
        _ => return Ok(None),
    };
    let base = look.commit(upstream)?;
    let tip = look.commit(switches_to.unwrap_or("HEAD"))?;
    let (Some(base), Some(tip)) = (base, tip) else {
        return Ok(None);
    };
    let mut acts = Vec::new();
    if let Some(branch) = switches_to {
        acts.push(Act::Switches {
            to: branch.to_owned(),
        });
    }
    let range = format!("{base}..{tip}");
    let is_in_place = words.has_only(&REBASE_LEAVES_WHAT_IS_IN_PLACE)
        && look.holds(&tip, &base)?
        && !look.has_a_merge(&range)?;
    if is_in_place {
        return Ok(Some(acts));
    }
    let commits = look.commits(&[&range])?;
    acts.push(if commits.is_empty() {
        Act::MovesBranch {
            branch: match switches_to {
                Some(branch) => Some(branch.to_owned()),
                None => look.branch()?,
            },
            leaves: commits,
        }
    } else {
        Act::Rewrites { commits }
    });
    Ok(Some(acts))
}

const BRANCH: Options = Options(&[
    "verbose/v",
    "quiet/q",
    "track/t?!",
    "set-upstream-to/u=!",
    "unset-upstream!",
    "color?",
    "remotes/r",
    "contains=",
    "no-contains=",
    "abbrev?",
    "all/a",
    "delete/d",
    "/D",
    "move/m!",
    "/M!",
    "omit-empty",
    "copy/c!",
    "/C!",
    "list/l",
    "show-current",
    "create-reflog",
    "edit-description!",
    "delete-merged=!",
    "dry-run!",
    "force/f",
    "merged=",
    "no-merged=",
    "forked=",
    "column?",
    "sort=",
    "points-at=",
    "ignore-case/i",
    "recurse-submodules!",
    "format=",
]);
const LISTS: &[&str] = &[
    "list",
    "contains",
    "no-contains",
    "merged",
    "no-merged",
    "forked",
    "points-at",
    "show-current",
];

const LAST_WORD_DEFAULTS_TO_HEAD: [&str; 4] =
    ["--contains", "--no-contains", "--merged", "--no-merged"];

fn with_the_value_git_assumes(args: &[String]) -> Vec<String> {
    let mut args = args.to_vec();
    if args
        .last()
        .is_some_and(|last| LAST_WORD_DEFAULTS_TO_HEAD.contains(&last.as_str()))
    {
        args.push(String::from("HEAD"));
    }
    args
}

fn lists(words: &Words) -> bool {
    words.has_any(LISTS) || words.operands().is_empty()
}

fn tag_only_lists(words: &Words) -> bool {
    !words.has("delete") && (lists(words) || words.has_any(&["verify", "n"]))
}

pub(super) fn only_lists(name: &str, args: &[String]) -> bool {
    match name {
        "branch" => BRANCH
            .read(&with_the_value_git_assumes(args))
            .is_some_and(|words| !words.has_any(&["delete", "D"]) && lists(&words)),
        "tag" => TAG
            .read(&with_the_value_git_assumes(args))
            .is_some_and(|words| tag_only_lists(&words)),
        "stash" => args.split_first().is_some_and(|(act, rest)| {
            STASH_LISTS.contains(&act.as_str()) && !writes_a_file_or_runs_a_program(act, rest)
        }),
        "clean" => CLEAN
            .read_as_written(args)
            .is_some_and(|words| words.has("dry-run")),
        _ => false,
    }
}

fn branch(look: &Look, args: &[String]) -> Acts {
    let Some(words) = BRANCH.read(&with_the_value_git_assumes(args)) else {
        return Ok(None);
    };
    if words.has_any(&["delete", "D"]) {
        let kind = if words.has("remotes") {
            REMOTE_BRANCHES
        } else {
            BRANCHES
        };
        let refs = words.operands().iter();
        return Ok(Some(vec![Act::DeletesRefs {
            refs: refs.map(|name| format!("{kind}{name}")).collect(),
        }]));
    }
    if lists(&words) {
        return Ok(Some(Vec::new()));
    }
    let (name, start) = match words.operands() {
        [name] => (name, "HEAD"),
        [name, start] => (name, start.as_str()),
        _ => return Ok(None),
    };
    let exists = look.commit(&format!("{BRANCHES}{name}"))?.is_some();
    if !words.has("force") || !exists {
        return Ok(None);
    }
    match look.commit(start)? {
        Some(to) => Ok(Some(look.moves(name, &to)?.into_iter().collect())),
        None => Ok(None),
    }
}

const TAG: Options = Options(&[
    "list/l",
    "/n?",
    "delete/d",
    "verify/v",
    "annotate/a",
    "message/m=",
    "file/F=",
    "trailer=",
    "edit/e",
    "sign/s",
    "cleanup=",
    "local-user/u=",
    "force/f",
    "create-reflog",
    "column?",
    "contains=",
    "no-contains=",
    "merged=",
    "no-merged=",
    "omit-empty",
    "sort=",
    "points-at=",
    "format=",
    "color?",
    "ignore-case/i",
]);

fn tag(_: &Look, args: &[String]) -> Acts {
    let Some(words) = TAG.read(&with_the_value_git_assumes(args)) else {
        return Ok(None);
    };
    if words.has("delete") {
        let refs = words.operands().iter();
        return Ok(Some(vec![Act::DeletesRefs {
            refs: refs.map(|name| format!("{TAGS}{name}")).collect(),
        }]));
    }
    Ok(tag_only_lists(&words).then(Vec::new))
}

const UPDATE_REF: Options = Options(&[
    "/m=",
    "/d",
    "no-deref",
    "/z!",
    "stdin!",
    "create-reflog",
    "batch-updates/0!",
]);

fn update_ref(_: &Look, args: &[String]) -> Acts {
    let Some(words) = UPDATE_REF.read(args) else {
        return Ok(None);
    };
    Ok(match words.operands() {
        [name] | [name, _] if words.has("d") => Some(vec![Act::DeletesRefs {
            refs: vec![name.clone()],
        }]),
        _ => None,
    })
}

const STASH_LISTS: [&str; 2] = ["list", "show"];
const STASH_PUSH: Options = Options(&[
    "keep-index/k",
    "staged/S",
    "patch/p",
    "auto-advance",
    "unified/U=",
    "inter-hunk-context=",
    "quiet/q",
    "include-untracked/u",
    "all/a",
    "message/m=",
    "pathspec-from-file=!",
    "pathspec-file-nul!",
]);
const STASH_ENTRY: Options = Options(&[
    "quiet/q",
    "index",
    "label-ours=",
    "label-theirs=",
    "label-base=",
]);

fn stash(look: &Look, args: &[String]) -> Acts {
    let (name, rest) = match args.split_first() {
        None => ("push", args),
        Some((first, _)) if first.starts_with('-') => ("push", args),
        Some((name, rest)) => (name.as_str(), rest),
    };
    match name {
        name if STASH_LISTS.contains(&name) => {
            Ok((!writes_a_file_or_runs_a_program(name, rest)).then(Vec::new))
        }
        "clear" if rest.is_empty() => Ok(Some(vec![Act::Stashes(Stash::Clears)])),
        "push" | "save" => {
            let Some(words) = STASH_PUSH.read(rest) else {
                return Ok(None);
            };
            let is_only_assumed = args.first().is_none_or(|first| first != name);
            if is_only_assumed
                && words.around_the_dashes().is_none()
                && !words.operands().is_empty()
                && !words.has("patch")
            {
                return Ok(None);
            }
            let paths = if name == "save" {
                &[]
            } else {
                words.operands()
            };
            Ok(Some(vec![Act::Stashes(puts(look, &words, paths)?)]))
        }
        "apply" | "pop" | "drop" => {
            let Some(words) = STASH_ENTRY.read(rest) else {
                return Ok(None);
            };
            let entry = match words.operands() {
                [] => None,
                [entry] => Some(entry_named(entry)),
                _ => return Ok(None),
            };
            Ok(Some(vec![Act::Stashes(match name {
                "apply" => Stash::Applies {
                    entry,
                    restores_the_index: words.has("index"),
                },
                "pop" => Stash::Pops {
                    entry,
                    restores_the_index: words.has("index"),
                },
                _ => Stash::Drops { entry },
            })]))
        }
        "branch" => Ok(match STASH_ENTRY.read(rest).as_ref().map(Words::operands) {
            Some([to, entry @ ..]) if entry.len() < 2 => Some(vec![
                Act::Switches { to: to.clone() },
                Act::Stashes(Stash::Pops {
                    entry: entry.first().map(|entry| entry_named(entry)),
                    restores_the_index: true,
                }),
            ]),
            _ => None,
        }),
        _ => Ok(None),
    }
}

fn entry_named(entry: &str) -> String {
    if !entry.is_empty() && entry.chars().all(|c| c.is_ascii_digit()) {
        format!("stash@{{{entry}}}")
    } else {
        entry.to_owned()
    }
}

fn puts(look: &Look, words: &Words, paths: &[String]) -> anyhow::Result<Stash> {
    let takes_untracked = words.has_any(&["include-untracked", "all"]);
    let changed = look.changes(
        paths,
        if takes_untracked {
            Untracked::Listed
        } else {
            Untracked::LeftOut
        },
        Submodules::WhenTheirCommitMoved,
    )?;
    let only_staged = words.has("staged");
    let keeps_the_index =
        words.has("keep-index") || (words.has("patch") && !words.turns_off("keep-index"));
    let still_staged = paths_of(&changed, |changed| keeps_the_index && changed.staged);
    let come_back_staged = paths_of(&changed, |changed| changed.added);
    let mut files = paths_where(changed, |changed| {
        if only_staged {
            changed.staged
        } else {
            !keeps_the_index || changed.unstaged || changed.untracked
        }
    });
    if words.has("all") {
        files.extend(look.ignored(paths)?);
    }
    Ok(Stash::Puts {
        files,
        still_staged,
        come_back_staged,
    })
}
