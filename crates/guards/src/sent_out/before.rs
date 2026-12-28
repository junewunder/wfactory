use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::guard::where_it_is_or_would_be;
use wf::report::shell::RanIn;
use wf::report::shell::git::{Act, Does, Stash};

use super::flags::{Flags, Read};
use super::ignored::IgnoredByThen;
use super::tree::{
    Added, BRANCHES, Change, Content, Covers, HEAD, Stand, Tree, change_of, changed_names,
    empty_tree, forked_from, is_head, revision, tracked_names,
};
use super::{Place, Sending};
use crate::git::Git;

pub const CHANGES_WHAT_IS_SENT: &[&str] = &[
    "add",
    "stage",
    "stash",
    "reset",
    "restore",
    "rm",
    "checkout",
    "switch",
    "rebase",
    "merge",
    "pull",
    "cherry-pick",
    "revert",
    "am",
    "branch",
    "update-ref",
    "filter-branch",
    "filter-repo",
];
const ASKS_FOR_HELP: [&str; 2] = ["-h", "--help"];
const PICKS_LINES: [&str; 6] = ["-p", "--patch", "-i", "--interactive", "-e", "--edit"];
const PICKS_PATCHES: [&str; 2] = ["-p", "--patch"];
const ENDS_THE_FLAGS: &str = "--";
const IGNORED_NOW: &str = "git add may include files that are ignored now because this call changes .gitignore. Run git add in a separate call to check the staged files at commit";

const STAGES: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &["--chmod", "--pathspec-from-file"],
};
const RESETS: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &["-U", "--unified", "--pathspec-from-file"],
};
const RESTORES: Flags = Flags {
    text: &["-s", "--source"],
    file: &[],
    other_with_a_value: &["--conflict", "-U", "--unified", "--pathspec-from-file"],
};
const SWITCHES: Flags = Flags {
    text: &[
        "-b",
        "-B",
        "-c",
        "-C",
        "--create",
        "--force-create",
        "--orphan",
    ],
    file: &[],
    other_with_a_value: &["--conflict", "-U", "--unified", "--pathspec-from-file"],
};
const MERGES: Flags = Flags {
    text: &["-m", "--message"],
    file: &["-F", "--file"],
    other_with_a_value: &[
        "-s",
        "--strategy",
        "-X",
        "--strategy-option",
        "--into-name",
        "--cleanup",
    ],
};
const PULLS: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &[
        "-s",
        "--strategy",
        "-X",
        "--strategy-option",
        "-j",
        "--jobs",
        "-o",
        "--server-option",
        "--depth",
        "--deepen",
        "--cleanup",
        "--upload-pack",
        "--refmap",
    ],
};
const PICKS: Flags = Flags {
    text: &["-m", "--mainline"],
    file: &[],
    other_with_a_value: &["--strategy", "-X", "--strategy-option", "--cleanup"],
};
const BRANCH: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &["-u", "--set-upstream-to"],
};

pub struct At<'a> {
    pub nth: usize,
    pub found: &'a RanIn,
    pub folder: &'a Path,
    pub name: &'a str,
    pub args: &'a [String],
}

impl At<'_> {
    fn around_the_dashes(&self, flags: Flags) -> Option<(Vec<String>, Vec<String>)> {
        let dashes = self.args.iter().position(|arg| arg == ENDS_THE_FLAGS)?;
        let before = flags.read(&self.args[..dashes]).operands;
        Some((before, self.args[dashes + 1..].to_vec()))
    }
}

struct Taken<'a> {
    paths: &'a [String],
    content: Content,
    index: bool,
    disk: bool,
}

fn files_in(does: Does) -> Vec<PathBuf> {
    let Does::Acts(acts) = does else {
        return Vec::new();
    };
    let mut named = Vec::new();
    for act in acts {
        match act {
            Act::Stages { files, .. } | Act::Unstages { files } | Act::Discards { files } => {
                named.extend(files);
            }
            _ => {}
        }
    }
    named
}

fn content_at(tree: &Tree, stand: &Stand) -> Option<Content> {
    if *stand == tree.now {
        return Some(Content::Commit(tree.base().to_owned()));
    }
    stand.tip.clone().map(Content::Commit)
}

impl Sending<'_> {
    pub(super) fn follows(
        &mut self,
        at: &At<'_>,
        does: Does,
        tree: &mut Tree,
    ) -> anyhow::Result<()> {
        if at
            .args
            .iter()
            .any(|arg| ASKS_FOR_HELP.contains(&arg.as_str()))
        {
            return Ok(());
        }
        match at.name {
            "add" | "stage" => self.adds(at, does, tree),
            "stash" => {
                if let Does::Acts(acts) = does {
                    for act in acts {
                        if let Act::Stashes(Stash::Puts { files, .. }) = act {
                            tree.restores_ignores(at.nth, &files);
                        }
                    }
                }
                tree.restores_a_stash |= matches!(
                    at.args.first().map(String::as_str),
                    Some("pop" | "apply" | "branch")
                );
                Ok(())
            }
            "rm" => removes(at, does, tree),
            "reset" => self.resets(at, does, tree),
            "restore" => self.restores(at, does, tree),
            "checkout" | "switch" => self.checks_out(at, does, tree),
            "merge" => self.merges(at, tree),
            "pull" => pulls(at, tree),
            "cherry-pick" | "revert" => picks(at, tree),
            "branch" => branches(at, does, tree),
            "rebase" if does == Does::OnlyReads => Ok(()),
            "am" => {
                tree.now.is_unread_after(at.name);
                Ok(())
            }
            _ => {
                tree.now = Stand::known_only_after(at.name);
                Ok(())
            }
        }
    }

    fn may_be_ignored(
        &mut self,
        tree: &Tree,
        file: &Path,
        by_then: Option<&IgnoredByThen>,
        named: &[PathBuf],
    ) -> anyhow::Result<bool> {
        if is_ignored(&tree.top, file)? {
            if by_then.is_some_and(|rules| rules.may_expose(file)) {
                self.leaves_out(IGNORED_NOW);
            }
            return Ok(true);
        }
        if named.contains(&tree.top.join(file)) {
            return Ok(false);
        }
        let may_be = match by_then {
            Some(by_then) => by_then.holds(file)?,
            None => false,
        };
        if may_be {
            self.leaves_out(&format!(
                "whether git ignores {} is known only when it runs",
                file.display()
            ));
        }
        Ok(may_be)
    }

    fn adds(&mut self, at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
        let read = STAGES.read(at.args);
        if does == Does::OnlyReads {
            return Ok(());
        }
        if read.has(&PICKS_LINES) {
            self.leaves_out("which lines it stages is known only when it runs");
            return Ok(());
        }
        let only_tracked = read.has(&["-u", "--update"]);
        let forced = read.has(&["-f", "--force"]);
        tree.adds.push(Added {
            covers: (!read.operands.is_empty()).then(|| Covers::of(at.folder, &read.operands)),
            only_tracked,
            forced,
        });
        let Does::Acts(acts) = does else {
            self.leaves_out("which files it stages is known only when it runs");
            return Ok(());
        };
        let folder = if read.operands.is_empty() {
            tree.top.clone()
        } else {
            at.folder.to_owned()
        };
        let by_then = if only_tracked || forced {
            None
        } else {
            IgnoredByThen::before(tree, &self.call.ran[..=at.nth])?
        };
        if let Some(rules) = &by_then
            && rules.may_expose_ignored(&tree.top, &folder, &read.operands)?
        {
            self.leaves_out(IGNORED_NOW);
        }
        let named: Vec<PathBuf> = read
            .operands
            .iter()
            .map(|named| where_it_is_or_would_be(&at.folder.join(named)))
            .collect();
        let mut staged = BTreeSet::new();
        for act in acts {
            if let Act::Stages {
                files,
                already_staged,
                untracked,
            } = act
            {
                for file in &untracked {
                    if forced || !self.may_be_ignored(tree, file, by_then.as_ref(), &named)? {
                        tree.untracked.insert(file.clone());
                    }
                }
                staged.extend(files.into_iter().filter(|file| !untracked.contains(file)));
                staged.extend(already_staged);
            }
        }
        if !tree.index_is_as_it_was() {
            staged.extend(changed_names(at.folder, &[tree.base()], &read.operands)?);
        }
        for file in staged {
            if !tree.let_go.contains(&file) {
                tree.stage(file);
            }
        }
        if only_tracked || tree.let_go.is_empty() {
            return Ok(());
        }
        let taken = tracked_names(&folder, &read.operands)?;
        let back: Vec<PathBuf> = tree.let_go.intersection(&taken).cloned().collect();
        for file in back {
            if *tree.on_disk(&file) != Content::Nowhere
                && (forced || !self.may_be_ignored(tree, &file, by_then.as_ref(), &named)?)
            {
                tree.stage(file);
            }
        }
        Ok(())
    }

    fn resets(&mut self, at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
        let read = RESETS.read(at.args);
        if read.has(&PICKS_PATCHES) {
            self.leaves_out("which lines it unstages is known only when it runs");
            return Ok(());
        }
        let around = at.around_the_dashes(RESETS);
        let has_dashes = around.is_some();
        let (mut before, mut paths) = around.unwrap_or_else(|| (read.operands.clone(), Vec::new()));
        if !has_dashes && before.len() > 1 {
            paths = before.split_off(1);
        }
        let mut target = match before.first() {
            Some(named) => tree.stand_of(named)?,
            None => Some(tree.now.clone()),
        };
        if let (false, None, Some(named)) = (has_dashes, &target, before.first()) {
            let covers = Covers::of(at.folder, std::slice::from_ref(named));
            let is_a_path = does != Does::Unknown || !tree.touched_in(&covers).is_empty();
            if is_a_path {
                paths.insert(0, named.clone());
                target = Some(tree.now.clone());
            }
        }
        let Some(target) = target else {
            tree.now = Stand::known_only_after(at.name);
            return Ok(());
        };
        if !paths.is_empty() {
            let Some(content) = content_at(tree, &target) else {
                self.leaves_out("which files it unstages is known only when it runs");
                return Ok(());
            };
            let taken = Taken {
                paths: &paths,
                content,
                index: true,
                disk: false,
            };
            return takes(at, does, tree, &taken);
        }
        if read.has(&["--hard"]) {
            tree.merging = None;
            let base = target.on.first().cloned();
            tree.everything_is(at.nth, base.map_or_else(|| empty_tree(&tree.top), Ok)?)?;
            tree.now = target;
            return Ok(());
        }
        tree.moves_to(target)?;
        if read.has(&["--merge", "--keep"]) {
            self.leaves_out("which changes it keeps is known only when it runs");
        } else if !read.has(&["--soft"]) {
            tree.merging = None;
            tree.index_is_the_commit()?;
        }
        Ok(())
    }

    fn restores(&mut self, at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
        let read = RESTORES.read(at.args);
        if read.has(&PICKS_PATCHES) {
            self.leaves_out("which lines it restores is known only when it runs");
            return Ok(());
        }
        let index = read.has(&["-S", "--staged"]);
        let content = match read.texts.last() {
            Some((_, source)) => tree
                .stand_of(source)?
                .and_then(|stand| content_at(tree, &stand)),
            None if index => Some(Content::Commit(tree.base().to_owned())),
            None => Some(Content::Index),
        };
        let Some(content) = content else {
            self.leaves_out("what it restores is known only when it runs");
            return Ok(());
        };
        let taken = Taken {
            paths: &read.operands,
            content,
            index,
            disk: !index || read.has(&["-W", "--worktree"]),
        };
        takes(at, does, tree, &taken)
    }

    fn checks_out(&mut self, at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
        let read = SWITCHES.read(at.args);
        if read.has(&PICKS_PATCHES) {
            self.leaves_out("which lines it checks out is known only when it runs");
            return Ok(());
        }
        if does == Does::OnlyReads {
            return Ok(());
        }
        let forced = read.has(&["-f", "--force", "--discard-changes"]);
        let switches = match &does {
            Does::Acts(acts) => acts.iter().find_map(|act| match act {
                Act::Switches { to } => Some(to.clone()),
                _ => None,
            }),
            _ => None,
        };
        let is_unknown = !matches!(does, Does::Acts(_));
        let is_a_switch = switches.is_some()
            || at.name == "switch"
            || !read.texts.is_empty()
            || (is_unknown && read.operands.len() == 1);
        if is_a_switch {
            let from = tree.now.tip.clone();
            self.switches(at, &read, switches.as_deref(), tree)?;
            if from != tree.now.tip {
                match (from, tree.now.tip.clone()) {
                    (Some(from), Some(to)) => tree.changes_ignores(at.nth, &[&from, &to])?,
                    _ => tree.may_change_any_ignore = true,
                }
            }
        } else if !read.operands.is_empty() {
            let (named, paths) = match at.around_the_dashes(SWITCHES) {
                Some((before, paths)) => (before.first().cloned(), paths),
                None => match tree.stand_of(&read.operands[0])? {
                    Some(_) => (Some(read.operands[0].clone()), read.operands[1..].to_vec()),
                    None => (None, read.operands.clone()),
                },
            };
            let from = match &named {
                Some(named) => tree
                    .stand_of(named)?
                    .and_then(|stand| content_at(tree, &stand)),
                None => Some(Content::Index),
            };
            let Some(content) = from else {
                self.leaves_out("what it checks out is known only when it runs");
                return Ok(());
            };
            let taken = Taken {
                paths: &paths,
                content,
                index: named.is_some(),
                disk: true,
            };
            return takes(at, does, tree, &taken);
        }
        if forced {
            tree.everything_is(at.nth, tree.base().to_owned())?;
        }
        Ok(())
    }

    fn switches(
        &mut self,
        at: &At<'_>,
        read: &Read,
        to: Option<&str>,
        tree: &mut Tree,
    ) -> anyhow::Result<()> {
        let named = read.operands.first().map(String::as_str);
        if let Some((flag, new)) = read.texts.last() {
            if *flag == "--orphan" {
                let empty = empty_tree(&tree.top)?;
                if at.name == "switch" {
                    tree.everything_is(at.nth, empty)?;
                } else {
                    tree.bases = vec![empty];
                }
                tree.switches_to(Some(new.clone()), Stand::default());
                return Ok(());
            }
            let stand = match named {
                Some(named) => tree.stand_of(named)?,
                None => Some(tree.now.clone()),
            };
            tree.switches_to(
                Some(new.clone()),
                stand.unwrap_or_else(|| Stand::known_only_after(at.name)),
            );
            return Ok(());
        }
        let named = named.unwrap_or(HEAD);
        let detaches = read.has(&["-d", "--detach"]);
        if let Some((branch, stand)) = tree.before.clone().filter(|_| named == "-") {
            tree.switches_to(branch.filter(|_| !detaches), stand);
            return Ok(());
        }
        let to = to.unwrap_or(named);
        let is_a_branch = tree.branch_stand(to).is_some()
            || revision(&tree.top, &format!("{BRANCHES}{to}"))?.is_some();
        let (branch, stand) = if is_a_branch && !detaches {
            (Some(to.to_owned()), tree.stand_of(to)?)
        } else if let Some(stand) = tree.stand_of(named)? {
            let tracks = read.has(&["-t", "--track"]);
            (tracks.then(|| to.to_owned()), Some(stand))
        } else {
            (Some(to.to_owned()), tree.on_a_remote(to)?)
        };
        tree.switches_to(
            branch,
            stand.unwrap_or_else(|| Stand::known_only_after(at.name)),
        );
        Ok(())
    }

    fn merges(&mut self, at: &At<'_>, tree: &mut Tree) -> anyhow::Result<()> {
        let read = MERGES.read(at.args);
        if read.has(&["--abort", "--quit"]) {
            return Ok(());
        }
        if read.has(&["--continue"]) {
            tree.may_change_any_ignore = true;
            tree.now.is_unread_after(at.name);
            return Ok(());
        }
        for (_, text) in &read.texts {
            self.tells_a_word(&Place::MessageOfACommit(None), text, at.folder);
        }
        for file in &read.files {
            self.tells_a_file_or_the_input(file, at.found, at.folder);
        }
        let upstream = [String::from("@{upstream}")];
        let named = if read.operands.is_empty() {
            &upstream[..]
        } else {
            &read.operands
        };
        for named in named {
            let stand = match named.as_str() {
                "FETCH_HEAD" => None,
                named => tree.stand_of(named)?,
            };
            let Some(other) = stand else {
                tree.may_change_any_ignore = true;
                tree.now.is_unread_after(at.name);
                continue;
            };
            let squash = read.has(&["--squash"]);
            if let (Some(ours), Some(theirs)) = (&tree.now.tip, &other.tip) {
                let base = forked_from(&tree.top, ours, theirs)?;
                if base == *theirs {
                    continue;
                }
                let is_moved_along =
                    base == *ours && !squash && !read.has(&["--no-ff", "--no-commit"]);
                tree.changes_ignores(at.nth, &[&base, theirs])?;
                if is_moved_along {
                    tree.now = other;
                    continue;
                }
            } else {
                tree.may_change_any_ignore = true;
            }
            if squash {
                squashes(tree, &other)?;
            } else {
                tree.now.takes_in(other);
            }
        }
        Ok(())
    }
}

fn is_ignored(top: &Path, file: &Path) -> anyhow::Result<bool> {
    Ok(Git::new(top, &["check-ignore", "--quiet", "--no-index"])
        .path(file)
        .bytes_or_none_at_exit_1()?
        .is_some())
}

fn takes(at: &At<'_>, does: Does, tree: &mut Tree, taken: &Taken<'_>) -> anyhow::Result<()> {
    let covers = Covers::of(at.folder, taken.paths);
    let mut files: BTreeSet<PathBuf> = files_in(does).into_iter().collect();
    files.extend(tree.touched_in(&covers));
    if let Content::Commit(commit) = &taken.content {
        if commit != tree.base() {
            files.extend(changed_names(
                at.folder,
                &[tree.base(), commit],
                taken.paths,
            )?);
        }
        if taken.index {
            let not_in_it = ["--cached", "--diff-filter=A", commit];
            let new = changed_names(at.folder, &not_in_it, taken.paths)?;
            tree.let_go.extend(new);
        }
    }
    if taken.disk {
        tree.restores_ignores(at.nth, &files);
    }
    for file in files {
        tree.becomes(file, &taken.content, taken.index, taken.disk);
    }
    Ok(())
}

fn removes(at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
    if does == Does::OnlyReads {
        return Ok(());
    }
    let read = STAGES.read(at.args);
    let stays_on_disk = read.has(&["--cached"]);
    let mut files = files_in(does);
    files.extend(tree.touched_in(&Covers::of(at.folder, &read.operands)));
    for file in files {
        if stays_on_disk {
            tree.let_go.insert(file.clone());
        }
        tree.becomes(file, &Content::Nowhere, true, !stays_on_disk);
    }
    Ok(())
}

fn squashes(tree: &mut Tree, other: &Stand) -> anyhow::Result<()> {
    for theirs in &other.on {
        let from = match tree.now.on.first() {
            Some(ours) => forked_from(&tree.top, ours, theirs)?,
            None => empty_tree(&tree.top)?,
        };
        tree.brings.push(Change {
            from: vec![from],
            to: theirs.clone(),
        });
    }
    for picked in &other.picked {
        tree.brings.push(change_of(&tree.top, picked, None)?);
    }
    tree.brings.extend(other.made_of.iter().cloned());
    Ok(())
}

fn pulls(at: &At<'_>, tree: &mut Tree) -> anyhow::Result<()> {
    tree.may_change_any_ignore = true;
    let read = PULLS.read(at.args);
    let remote = match read.operands.first() {
        Some(remote) => remote.clone(),
        None => match &tree.branch {
            Some(branch) => setting(&tree.top, &format!("branch.{branch}.remote"))?
                .unwrap_or_else(|| String::from("origin")),
            None => String::from("origin"),
        },
    };
    if remote == "." {
        tree.now.is_unread_after(at.name);
    } else {
        tree.now.pulled_from.push(remote);
    }
    Ok(())
}

fn picks(at: &At<'_>, tree: &mut Tree) -> anyhow::Result<()> {
    let read = PICKS.read(at.args);
    if read.has(&["--abort", "--quit"]) {
        return Ok(());
    }
    let named: Option<Vec<String>> = read
        .operands
        .iter()
        .map(|named| tree.as_named_now(named))
        .collect();
    let commits = match named {
        Some(named) if !named.is_empty() => {
            let mut args = vec!["rev-list", "--no-walk"];
            args.extend(named.iter().map(String::as_str));
            args.push(ENDS_THE_FLAGS);
            Git::new(&tree.top, &args).text().ok()
        }
        _ => None,
    };
    let Some(commits) = commits else {
        tree.may_change_any_ignore = true;
        tree.now.is_unread_after(at.name);
        return Ok(());
    };
    let against = read
        .texts
        .last()
        .and_then(|(_, parent)| parent.parse::<usize>().ok());
    let is_only_staged = read.has(&["-n", "--no-commit"]);
    for commit in commits.lines() {
        let mut change = change_of(&tree.top, commit, against)?;
        for parent in &change.from {
            tree.changes_ignores(at.nth, &[parent, commit])?;
        }
        if at.name == "revert" {
            change = Change {
                from: vec![commit.to_owned()],
                to: change.from.swap_remove(0),
            };
        } else if !is_only_staged && against.is_none() {
            tree.now.picked.push(commit.to_owned());
            tree.now.tip = None;
            continue;
        }
        if is_only_staged {
            tree.brings.push(change);
        } else {
            tree.now.made_of.push(change);
            tree.now.tip = None;
        }
    }
    Ok(())
}

fn branches(at: &At<'_>, does: Does, tree: &mut Tree) -> anyhow::Result<()> {
    if does == Does::OnlyReads {
        return Ok(());
    }
    let read = BRANCH.read(at.args);
    if read.has(&["-d", "-D", "--delete", "--unset-upstream"]) {
        return Ok(());
    }
    let renames = read.has(&["-m", "-M", "--move"]);
    let copies = read.has(&["-c", "-C", "--copy"]);
    let (new, stand) = match &read.operands[..] {
        [new] => (new, Some(tree.now.clone())),
        [old, new] if renames || copies => (new, tree.stand_of(old)?),
        [new, start] => (new, tree.stand_of(start)?),
        _ => return Ok(()),
    };
    let is_the_one_checked_out = renames
        && match &read.operands[..] {
            [old, _] => is_head(old) || tree.branch.as_ref() == Some(old),
            _ => true,
        };
    if is_the_one_checked_out {
        tree.branch = Some(new.clone());
        return Ok(());
    }
    let stand = stand.unwrap_or_else(|| Stand::known_only_after(at.name));
    tree.moved.insert(new.clone(), stand);
    Ok(())
}

pub fn setting(top: &Path, key: &str) -> anyhow::Result<Option<String>> {
    let value = Git::new(top, &["config", "--get", key]).bytes_or_none_at_exit_1()?;
    Ok(value.map(|value| String::from_utf8_lossy(&value).trim().to_owned()))
}
