use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::report::shell::git::Act;

use super::words::Words;
use crate::git::{Git, fields, path_of};

const PICKS_LINES: [(char, &str); 2] = [('p', "patch"), ('i', "interactive")];
const LEAVES_NO_CHANGE: [&str; 3] = ["hard", "merge", "keep"];
const NOT_IN_HEAD: [u8; 2] = *b"A?";
const NOT_STAGED: [u8; 2] = *b" ?";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    File(PathBuf),
    SomethingTracked,
    SomethingNew,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Change {
    staged: bool,
    unstaged: bool,
    is_new: bool,
}

impl Change {
    fn is_untracked(self) -> bool {
        self.is_new && !self.staged
    }

    fn is_there(self) -> bool {
        self.staged || self.unstaged
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reached {
    Surely,
    Perhaps,
    No,
}

pub struct PutAway {
    pub files: Vec<PathBuf>,
    taken: BTreeMap<What, Change>,
}

pub enum BroughtBack<'a> {
    MadeInThisCall(&'a PutAway),
    MadeBefore,
}

pub struct Changes {
    top: PathBuf,
    left: BTreeMap<What, Change>,
    at_first: BTreeSet<PathBuf>,
    written_since: BTreeSet<PathBuf>,
}

impl Changes {
    pub fn of(top: &Path) -> anyhow::Result<Changes> {
        let asked = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ];
        let answer = Git::new(top, &asked).bytes()?;
        let mut left = BTreeMap::new();
        let mut at_first = BTreeSet::new();
        for entry in fields(&answer) {
            let [index, work_tree, b' ', path @ ..] = entry else {
                anyhow::bail!("cannot read an entry of git status in {}", top.display());
            };
            let path = path_of(path);
            let change = Change {
                staged: !NOT_STAGED.contains(index),
                unstaged: *work_tree != b' ',
                is_new: NOT_IN_HEAD.contains(index),
            };
            at_first.insert(path.clone());
            left.insert(What::File(path), change);
        }
        Ok(Changes {
            top: top.to_path_buf(),
            left,
            at_first,
            written_since: BTreeSet::new(),
        })
    }

    pub fn may_be_anywhere(&mut self) {
        self.adds(What::SomethingTracked, false, true);
        let new = self.left.entry(What::SomethingNew).or_default();
        new.is_new = true;
        new.unstaged = true;
    }

    pub fn is_written(&mut self, file: PathBuf) -> anyhow::Result<()> {
        let is_tracked = || Git::new(&self.top, &["ls-files", "-z"]).path(&file).bytes();
        let is_ignored = || {
            Git::new(&self.top, &["check-ignore"])
                .path(&file)
                .bytes_or_none_at_exit_1()
        };
        let what = What::File(file.clone());
        let is_new = match self.left.get(&what) {
            Some(change) => change.is_new,
            None => is_tracked()?.is_empty(),
        };
        if is_new && !self.left.contains_key(&what) && is_ignored()?.is_some() {
            return Ok(());
        }
        let change = self.left.entry(what).or_default();
        change.unstaged = true;
        change.is_new = is_new;
        self.written_since.insert(file);
        Ok(())
    }

    fn adds(&mut self, what: What, staged: bool, unstaged: bool) {
        let change = self.left.entry(what).or_default();
        change.staged |= staged;
        change.unstaged |= unstaged;
    }

    fn reached(&self, what: &What, files: Option<&[PathBuf]>, is_whole: bool) -> Reached {
        let Some(files) = files else {
            return Reached::Perhaps;
        };
        match what {
            _ if is_whole => Reached::Surely,
            What::File(file) if files.contains(file) => Reached::Surely,
            What::File(file)
                if self.at_first.contains(file) && !self.written_since.contains(file) =>
            {
                Reached::No
            }
            _ => Reached::Perhaps,
        }
    }

    fn changes_each(
        &mut self,
        files: &[PathBuf],
        is_whole: bool,
        changes: impl Fn(&What, Change, Reached) -> Change,
    ) {
        let before = std::mem::take(&mut self.left);
        let mut after = BTreeMap::new();
        for (what, change) in before {
            let reached = self.reached(&what, Some(files), is_whole);
            let change = match reached {
                Reached::No => change,
                _ => changes(&what, change, reached),
            };
            if change.is_there() {
                after.insert(what, change);
            }
        }
        self.left = after;
    }

    pub fn follows(&mut self, acts: &[Act], words: &Words<'_>) {
        for act in acts {
            match act {
                Act::Stages { files, .. } if words.name == "rm" => self.removes(files),
                Act::Discards { .. } if words.name == "rm" => {}
                Act::Stages { files, .. } => self.stages(files, words),
                Act::Unstages { files } => self.unstages(files, words),
                Act::Commits {
                    files,
                    only_as_staged,
                } => self.commits(files, only_as_staged, words),
                Act::Discards { files } => self.discards(files, words),
                Act::RemovesUntracked { files } => {
                    let is_whole = words.has_letter('d') && words.name_all(words.operands());
                    self.cleans(files, is_whole);
                }
                Act::MovesBranch { .. }
                    if words.name == "reset"
                        && !LEAVES_NO_CHANGE.iter().any(|mode| words.has_long(mode)) =>
                {
                    let stays_staged = words.has_long("soft");
                    self.adds(What::SomethingTracked, stays_staged, !stays_staged);
                }
                _ => {}
            }
        }
    }

    fn removes(&mut self, files: &[PathBuf]) {
        for file in files {
            let what = What::File(file.clone());
            if self.left.get(&what).is_some_and(|change| change.is_new) {
                self.left.remove(&what);
            } else {
                let removed = Change {
                    staged: true,
                    ..Change::default()
                };
                self.left.insert(what, removed);
            }
        }
    }

    fn stages(&mut self, files: &[PathBuf], words: &Words<'_>) {
        let only_tracked = words.has('u', "update");
        let picks = picks_lines(words) || words.has('e', "edit");
        let paths = words.operands();
        let is_whole = words.name_all(paths);
        self.changes_each(files, is_whole, |_, change, reached| {
            if only_tracked && change.is_untracked() {
                return change;
            }
            Change {
                staged: true,
                unstaged: change.unstaged && (picks || reached == Reached::Perhaps),
                ..change
            }
        });
        for file in files.iter().filter(|file| !self.at_first.contains(*file)) {
            let ignored_before = Change {
                staged: true,
                unstaged: false,
                is_new: true,
            };
            self.left
                .entry(What::File(file.clone()))
                .or_insert(ignored_before);
        }
    }

    fn unstages(&mut self, files: &[PathBuf], words: &Words<'_>) {
        let is_whole = words.name_all(&words.paths_after_a_tree(&self.top).paths);
        let picks = picks_lines(words);
        self.changes_each(files, is_whole, |_, change, reached| Change {
            staged: change.staged && (picks || reached == Reached::Perhaps),
            unstaged: change.unstaged || change.staged,
            ..change
        });
    }

    fn commits(&mut self, files: &[PathBuf], only_as_staged: &[PathBuf], words: &Words<'_>) {
        if picks_lines(words) {
            return;
        }
        let takes_every_change = words.has('a', "all");
        let names_paths = !words.operands().is_empty();
        self.changes_each(files, !names_paths, |what, change, reached| {
            if reached == Reached::Perhaps {
                return change;
            }
            let is_taken_whole = if names_paths {
                !matches!(what, What::File(file) if only_as_staged.contains(file) && !change.is_new)
            } else {
                takes_every_change && !change.is_untracked() && *what != What::SomethingNew
            };
            Change {
                staged: false,
                unstaged: change.unstaged && !is_taken_whole,
                is_new: change.is_new && (change.is_untracked() || *what == What::SomethingNew),
            }
        });
    }

    fn discards(&mut self, files: &[PathBuf], words: &Words<'_>) {
        if picks_lines(words) {
            return;
        }
        let named = words.paths_after_a_tree(&self.top);
        let goes_whole =
            words.name == "reset" || (words.name != "restore" && named.paths.is_empty());
        let only_staged = words.has_long("merge") && words.name == "reset";
        let clears_the_index = goes_whole
            || match words.name {
                "restore" => words.has('S', "staged"),
                _ => named.tree.is_some(),
            };
        let is_whole = goes_whole || words.name_all(&named.paths);
        self.changes_each(files, is_whole, |what, change, reached| {
            let stays = reached == Reached::Perhaps
                || change.is_untracked()
                || (only_staged && !change.staged)
                || (change.is_new
                    && !goes_whole
                    && clears_the_index
                    && !matches!(what, What::File(file) if files.contains(file)));
            if stays {
                return change;
            }
            Change {
                staged: change.staged && !clears_the_index,
                unstaged: false,
                ..change
            }
        });
        if !goes_whole && named.tree_differs_from_head {
            self.adds(What::SomethingTracked, clears_the_index, true);
        }
    }

    fn cleans(&mut self, files: &[PathBuf], is_whole: bool) {
        self.changes_each(files, false, |_, change, reached| {
            let goes = change.is_untracked() && (is_whole || reached == Reached::Surely);
            if goes { Change::default() } else { change }
        });
    }

    pub fn puts_away(&mut self, files: Option<&[PathBuf]>, words: &Words<'_>) -> Option<PutAway> {
        let takes_untracked = words.takes_untracked();
        let is_whole = words.name_all(words.operands());
        let picks = picks_lines(words);
        let only_staged = words.has('S', "staged");
        let keeps_the_index =
            words.has('k', "keep-index") || (picks && !words.has_long("no-keep-index"));
        let mut taken = BTreeMap::new();
        let mut left = BTreeMap::new();
        for (what, change) in &self.left {
            let reached = self.reached(what, files, is_whole);
            let is_taken = reached != Reached::No
                && if change.is_untracked() {
                    takes_untracked
                } else {
                    change.staged || !only_staged
                };
            if is_taken {
                taken.insert(what.clone(), *change);
            }
            let stays = if !is_taken || picks || reached == Reached::Perhaps {
                *change
            } else {
                Change {
                    staged: change.staged && keeps_the_index,
                    unstaged: change.unstaged && only_staged,
                    ..*change
                }
            };
            if stays.is_there() {
                left.insert(what.clone(), stays);
            }
        }
        let named = files.unwrap_or_default();
        for file in named.iter().filter(|file| !self.at_first.contains(*file)) {
            let ignored = Change {
                staged: false,
                unstaged: true,
                is_new: true,
            };
            taken.entry(What::File(file.clone())).or_insert(ignored);
        }
        self.left = left;
        let files = named
            .iter()
            .filter(|file| taken.contains_key(&What::File((*file).clone())))
            .cloned()
            .collect();
        (!taken.is_empty()).then_some(PutAway { files, taken })
    }

    pub fn gets_back(&mut self, entry: &BroughtBack<'_>, restores_the_index: bool) {
        let BroughtBack::MadeInThisCall(entry) = entry else {
            self.adds(What::SomethingTracked, false, true);
            return;
        };
        for (what, change) in &entry.taken {
            let comes_back_as_it_was = restores_the_index || change.is_new;
            let back = self.left.entry(what.clone()).or_default();
            back.is_new = change.is_new;
            back.staged |= change.staged && comes_back_as_it_was;
            back.unstaged |= change.unstaged || !comes_back_as_it_was;
        }
    }
}

fn picks_lines(words: &Words<'_>) -> bool {
    PICKS_LINES
        .iter()
        .any(|(letter, long)| match (words.name, *letter) {
            ("commit", 'i') => words.has_long(long),
            _ => words.has(*letter, long),
        })
}
