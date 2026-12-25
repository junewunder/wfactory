use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::report::shell::RanIn;
use wf::report::shell::git::{Act, Does, what_git_would_do};

use super::added_lines::{AS_THIS_READS_IT, AddedLines};
use super::flags::{Flags, Read};
use super::{Place, Sending};
use crate::git::{Git, HowFar};
use crate::git_words::subcommand;

const COMMITS: Flags = Flags {
    text: &["-m", "--message", "--trailer"],
    file: &["-F", "--file"],
    other_with_a_value: &[
        "-C",
        "-c",
        "-t",
        "-U",
        "--reuse-message",
        "--reedit-message",
        "--template",
        "--author",
        "--date",
        "--fixup",
        "--squash",
        "--cleanup",
        "--pathspec-from-file",
        "--unified",
        "--inter-hunk-context",
    ],
};
const STAGES: Flags = Flags {
    text: &[],
    file: &[],
    other_with_a_value: &["--chmod", "--pathspec-from-file"],
};
const PICKS_LINES: [&str; 6] = ["-p", "--patch", "-i", "--interactive", "-e", "--edit"];
const STAGES_EVERYTHING: [&str; 2] = ["-A", "--all"];

#[derive(Default)]
pub struct Tree {
    staged: BTreeSet<PathBuf>,
    untracked: BTreeSet<PathBuf>,
    gone: BTreeSet<PathBuf>,
    adds: Vec<PathBuf>,
    pub amends: Option<String>,
    pub rewrites: bool,
}

impl Sending<'_> {
    pub(super) fn git(
        &mut self,
        found: &RanIn,
        folder: &Path,
        trees: &mut BTreeMap<PathBuf, Tree>,
    ) -> anyhow::Result<()> {
        let Some((name, args)) = subcommand(&found.ran.args) else {
            return Ok(());
        };
        let Some(call) = what_git_would_do(&found.ran, folder)? else {
            return Ok(());
        };
        let Some(checkout) = call.checkout else {
            self.leaves_out("the repository it acts in is not known");
            return Ok(());
        };
        let top = checkout.work_tree.unwrap_or(checkout.git_dir);
        let tree = trees.entry(top.clone()).or_default();
        match name {
            "push" => self.push(call.does, &top, tree),
            "commit" => {
                let read = COMMITS.read(args);
                self.commit(call.does, &read, &top, tree)?;
                for (_, text) in &read.texts {
                    self.tells_a_word(&Place::MessageOfACommit(None), text, folder);
                }
                for file in &read.files {
                    self.tells_a_file_or_the_input(file, found, folder);
                }
                Ok(())
            }
            _ => {
                self.follows(name, args, call.does, folder, tree);
                Ok(())
            }
        }
    }

    fn follows(&mut self, name: &str, args: &[String], does: Does, folder: &Path, tree: &mut Tree) {
        let stages = matches!(name, "add" | "stage");
        let read = STAGES.read(args);
        if stages && read.has(&PICKS_LINES) {
            self.leaves_out("which lines it stages is known only when it runs");
            return;
        }
        if stages {
            if read.has(&STAGES_EVERYTHING) {
                tree.adds.push(PathBuf::from("/"));
            }
            tree.adds.extend(
                read.operands
                    .iter()
                    .map(|named| wf::guard::where_it_is_or_would_be(&folder.join(named))),
            );
        }
        let acts = match does {
            Does::Acts(acts) => acts,
            Does::OnlyReads => return,
            _ if stages => {
                self.leaves_out("which files it stages is known only when it runs");
                return;
            }
            _ => {
                tree.rewrites |= matches!(name, "reset" | "rebase");
                return;
            }
        };
        for act in acts {
            match act {
                Act::Stages {
                    files,
                    already_staged,
                    untracked,
                } => {
                    for file in files.iter().chain(&already_staged) {
                        tree.gone.remove(file);
                    }
                    tree.staged.extend(files);
                    tree.untracked.extend(untracked);
                }
                Act::Unstages { files }
                | Act::Discards { files }
                | Act::RemovesUntracked { files } => {
                    for file in files {
                        tree.staged.remove(&file);
                        tree.untracked.remove(&file);
                        tree.gone.insert(file);
                    }
                }
                Act::MovesBranch { .. } | Act::Rewrites { .. } => tree.rewrites = true,
                _ => {}
            }
        }
    }

    fn commit(
        &mut self,
        does: Does,
        read: &Read,
        top: &Path,
        tree: &mut Tree,
    ) -> anyhow::Result<()> {
        let mut named = BTreeSet::new();
        match does {
            Does::OnlyReads => return Ok(()),
            Does::Acts(acts) => {
                for act in acts {
                    if let Act::Commits { files, .. } = act {
                        named.extend(files);
                    }
                }
            }
            _ => self.leaves_out("which files it commits is known only when it runs"),
        }
        let head = revision(top, "HEAD")?;
        let amends = read.has(&["--amend"]) && head.is_some();
        let base = match &head {
            Some(head) if amends => {
                if revision(top, "HEAD^2")?.is_some() {
                    head.clone()
                } else {
                    revision(top, "HEAD^1")?.map_or_else(|| empty_tree(top), Ok)?
                }
            }
            Some(head) => head.clone(),
            None => empty_tree(top)?,
        };
        let Tree {
            staged,
            untracked,
            gone,
            adds,
            ..
        } = std::mem::take(tree);
        let names_files = !read.operands.is_empty();
        if names_files {
            if let Some(head) = head.as_deref().filter(|_| amends) {
                self.added(top, &[&base, head], &|path| !named.contains(path))?;
            }
            if read.has(&["-i", "--include"]) {
                self.added(top, &["--cached", &base], &|path| !named.contains(path))?;
            }
            self.added(top, &[&base], &|path| {
                named.contains(path) || staged.contains(path)
            })?;
        } else if read.has(&["-a", "--all"]) {
            self.added(top, &[&base], &|_| true)?;
        } else {
            self.added(top, &["--cached", &base], &|path| {
                !staged.contains(path) && !gone.contains(path)
            })?;
            if staged.iter().any(|file| !untracked.contains(file)) {
                self.added(top, &[&base], &|path| staged.contains(path))?;
            }
        }
        for file in untracked {
            if self.time_is_up() {
                self.leaves_out("the time was up before every new file was read");
                break;
            }
            let whole = top.join(&file);
            if !whole.is_symlink() {
                self.tells_a_file(&whole, file);
            }
        }
        self.tells_what_is_written_and_added(top, &adds)?;
        if amends {
            tree.amends = head;
        }
        Ok(())
    }

    fn tells_what_is_written_and_added(
        &mut self,
        top: &Path,
        adds: &[PathBuf],
    ) -> anyhow::Result<()> {
        for file in &self.call.written {
            let is_added =
                file.starts_with(top) && adds.iter().any(|added| file.starts_with(added));
            if is_added
                && Git::new(top, &["check-ignore", "--quiet"])
                    .path(file)
                    .bytes_or_none_at_exit_1()?
                    .is_none()
            {
                self.tells_the_call();
                return Ok(());
            }
        }
        Ok(())
    }

    fn added(
        &mut self,
        top: &Path,
        against: &[&str],
        is_wanted: &dyn Fn(&Path) -> bool,
    ) -> anyhow::Result<()> {
        let mut args = vec!["-c", "core.quotePath=false", "diff"];
        args.extend(AS_THIS_READS_IT);
        args.extend(against);
        args.push("--");
        let mut lines = AddedLines::of(self.take, is_wanted, None);
        let how_far =
            Git::new(top, &args).each_line(self.call.stops_by, |line| lines.line(line))?;
        lines.tell();
        if how_far == HowFar::UntilTheTimeWasUp {
            self.leaves_out("the time was up before every changed file was read");
        }
        Ok(())
    }
}

pub fn revision(top: &Path, named: &str) -> anyhow::Result<Option<String>> {
    let commit = format!("{named}^{{commit}}");
    let args = [
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &commit,
    ];
    let answer = Git::new(top, &args).bytes_or_none_at_exit_1()?;
    Ok(answer.map(|id| String::from_utf8_lossy(&id).trim().to_owned()))
}

fn empty_tree(top: &Path) -> anyhow::Result<String> {
    Git::new(top, &["hash-object", "-t", "tree", "/dev/null"]).text()
}
