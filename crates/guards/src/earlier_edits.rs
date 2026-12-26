use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use wf::Hand;
use wf::anyhow;
use wf::first_look::{
    ChangedBefore, anything_was_changed_before, changed_before_each,
    was_changed_when_the_session_began,
};
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, LooksAfter, LooksAgain,
    Pattern, WhatRan,
};
use wf::report::shell::git::{Act, Does, Stash};

use crate::git::{Git, fields, path_of, what_git_would_do};
use crate::git_words::{NAMED_AT_MOST, OFFERED_AT_MOST, line_naming, named, subcommand};

const STAGES: [&str; 2] = ["add", "stage"];
const COMMITS: &str = "commit";
const PICKS_LINES: [&str; 2] = ["--patch", "--interactive"];
const PICKS_LINES_IN_ADD: [&str; 4] = ["-p", "-i", "-e", "--edit"];
const PICKS_LINES_IN_COMMIT: &str = "-p";
const MARKS_NEW_FILES: [&str; 2] = ["-N", "--intent-to-add"];
const ENDS_THE_FLAGS: &str = "--";
const STAGED_FILES: [&str; 5] = ["diff", "--cached", "--name-only", "--no-renames", "-z"];
const FILES_OF_THE_LAST_COMMIT: [&str; 8] = [
    "diff-tree",
    "-r",
    "--root",
    "--no-commit-id",
    "--name-only",
    "--no-renames",
    "-z",
    "HEAD",
];
const HOW_TO_COMMIT_THEM: &str =
    "with your message before the `--` and without `-a`, which leaves out what else is staged";

pub fn untouched() -> Guard {
    guard(
        "earlier-edits-untouched",
        Answer::Refuse,
        Advice {
            reason: String::from(
                "This takes in files that were changed before this session began and that it never touched.",
            ),
            instead: String::from("Name the session's own files in git add --."),
        },
        (refuses_the_untouched, says_what_untouched_it_took),
    )
}

pub fn mixed() -> Guard {
    guard(
        "earlier-edits-mixed",
        Answer::Warn,
        Advice {
            reason: String::from(
                "This takes in a file that holds changes from before this session began beside the session's own.",
            ),
            instead: String::from("Read its diff before you go on."),
        },
        (warns_of_the_mixed, says_what_mixed_it_staged),
    )
}

fn guard(
    name: &str,
    answer: Answer,
    advice: Advice,
    (looks_again, looks_after): (LooksAgain, LooksAfter),
) -> Guard {
    Guard {
        name: name.to_owned(),
        stops: Pattern::Where(stages_or_commits),
        answer,
        advice,
        examples: Examples {
            stopped: [
                "git add -A",
                "git add .",
                "git stage src",
                "git commit -am 'Fix the login'",
                "git commit -m 'Fix the login'",
                "git add -A && git commit -m x",
                "cd a && git -C b add -u",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git push",
                "git add -p src/login.rs",
                "git log --grep commit",
                "git stash",
                "echo git add -A",
                "cat > notes.md <<'EOF'\ngit add -A\nEOF",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks_again),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(looks_after)),
        at_git: None,
    }
}

fn stages_or_commits(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .any(|ran| ran.program == "git" && takes_whole_files(&ran.args))
}

fn takes_whole_files(git_arguments: &[String]) -> bool {
    let Some((name, arguments)) = subcommand(git_arguments) else {
        return false;
    };
    let picks_here = |word: &str| match name {
        COMMITS => word == PICKS_LINES_IN_COMMIT,
        _ => PICKS_LINES_IN_ADD.contains(&word),
    };
    (name == COMMITS || STAGES.contains(&name))
        && !arguments
            .iter()
            .map(String::as_str)
            .take_while(|word| *word != ENDS_THE_FLAGS)
            .any(|word| PICKS_LINES.contains(&word) || picks_here(word))
}

fn only_marks_new_files(git_arguments: &[String]) -> bool {
    subcommand(git_arguments).is_some_and(|(name, arguments)| {
        STAGES.contains(&name)
            && arguments
                .iter()
                .map(String::as_str)
                .take_while(|word| *word != ENDS_THE_FLAGS)
                .any(|word| MARKS_NEW_FILES.contains(&word))
    })
}

struct PutAway {
    files: Vec<PathBuf>,
    were_staged: BTreeSet<PathBuf>,
    come_back_staged: BTreeSet<PathBuf>,
}

#[derive(Default)]
struct Taken {
    staged: BTreeSet<PathBuf>,
    committed: BTreeSet<PathBuf>,
    untracked: BTreeSet<PathBuf>,
    marked: BTreeSet<PathBuf>,
    gone_from_the_index: BTreeSet<PathBuf>,
    gone_from_the_work_tree: BTreeSet<PathBuf>,
    put_away: Vec<PutAway>,
}

impl Taken {
    fn add(&mut self, act: Act, git_arguments: &[String]) {
        match act {
            Act::Stages {
                files, untracked, ..
            } if only_marks_new_files(git_arguments) => {
                let untracked: BTreeSet<PathBuf> = untracked.into_iter().collect();
                self.marked
                    .extend(files.into_iter().filter(|file| untracked.contains(file)));
            }
            Act::Stages {
                files,
                already_staged,
                untracked,
            } if takes_whole_files(git_arguments) => {
                let staged_again = already_staged
                    .into_iter()
                    .filter(|file| self.gone_from_the_index.contains(file));
                let staged: Vec<PathBuf> = files
                    .into_iter()
                    .chain(staged_again)
                    .filter(|file| !self.gone_from_the_work_tree.contains(file))
                    .collect();
                for file in staged {
                    self.gone_from_the_index.remove(&file);
                    self.staged.insert(file);
                }
                self.untracked.extend(untracked);
            }
            Act::Commits {
                files,
                only_as_staged,
            } if takes_whole_files(git_arguments) => {
                let only_as_staged: BTreeSet<PathBuf> = only_as_staged.into_iter().collect();
                self.committed.extend(files.into_iter().filter(|file| {
                    !self.gone_from_the_index.contains(file)
                        || (!only_as_staged.contains(file)
                            && !self.gone_from_the_work_tree.contains(file))
                }));
                self.staged.append(&mut self.marked);
            }
            Act::Unstages { files } => self.gone_from_the_index.extend(files),
            Act::Discards { files } | Act::RemovesUntracked { files } => {
                self.gone_from_the_index.extend(files.iter().cloned());
                self.gone_from_the_work_tree.extend(files);
            }
            Act::Stashes(stash) => self.stashes(stash),
            _ => {}
        }
    }

    fn stashes(&mut self, stash: Stash) {
        match stash {
            Stash::Puts {
                files,
                still_staged,
                come_back_staged,
            } => self.puts_away(
                files,
                &still_staged.into_iter().collect(),
                &come_back_staged,
            ),
            Stash::Applies {
                entry,
                restores_the_index,
            } => {
                if let Some(at) = self.place_of(entry.as_deref()) {
                    self.brings_back(at, restores_the_index);
                }
            }
            Stash::Pops {
                entry,
                restores_the_index,
            } => {
                if let Some(at) = self.place_of(entry.as_deref()) {
                    self.brings_back(at, restores_the_index);
                    self.put_away.remove(at);
                }
            }
            Stash::Drops { entry } => {
                if let Some(at) = self.place_of(entry.as_deref()) {
                    self.put_away.remove(at);
                }
            }
            Stash::Clears => self.put_away.clear(),
            _ => {}
        }
    }

    fn puts_away(
        &mut self,
        mut files: Vec<PathBuf>,
        still_staged: &BTreeSet<PathBuf>,
        come_back_staged: &[PathBuf],
    ) {
        files.retain(|file| {
            !self.gone_from_the_work_tree.contains(file) || !self.gone_from_the_index.contains(file)
        });
        if files.is_empty() {
            return;
        }
        let were_staged: BTreeSet<PathBuf> = files
            .iter()
            .filter(|file| !self.gone_from_the_index.contains(*file))
            .cloned()
            .collect();
        self.gone_from_the_work_tree.extend(files.iter().cloned());
        self.gone_from_the_index.extend(
            files
                .iter()
                .filter(|file| !still_staged.contains(*file))
                .cloned(),
        );
        self.put_away.push(PutAway {
            come_back_staged: come_back_staged
                .iter()
                .filter(|file| were_staged.contains(*file))
                .cloned()
                .collect(),
            were_staged,
            files,
        });
    }

    fn place_of(&self, entry: Option<&str>) -> Option<usize> {
        let from_the_latest: usize = match entry {
            None => 0,
            Some(entry) => entry
                .strip_prefix("stash@{")?
                .strip_suffix('}')?
                .parse()
                .ok()?,
        };
        self.put_away.len().checked_sub(from_the_latest + 1)
    }

    fn brings_back(&mut self, at: usize, restores_the_index: bool) {
        let put_away = &self.put_away[at];
        let staged = if restores_the_index {
            &put_away.were_staged
        } else {
            &put_away.come_back_staged
        };
        for file in &put_away.files {
            self.gone_from_the_work_tree.remove(file);
        }
        for file in staged {
            self.gone_from_the_index.remove(file);
        }
    }

    fn files(&self) -> Vec<&Path> {
        self.staged
            .union(&self.committed)
            .map(PathBuf::as_path)
            .collect()
    }
}

fn taken_by_tree(asked: &Asked<'_>) -> anyhow::Result<BTreeMap<PathBuf, Taken>> {
    let mut trees: BTreeMap<PathBuf, Taken> = BTreeMap::new();
    for found in asked.ran_in_folders() {
        let Some(folder) = found.folder else {
            continue;
        };
        let Some(call) = what_git_would_do(&found.ran, &folder)? else {
            continue;
        };
        let tree = call.checkout.and_then(|checkout| checkout.work_tree);
        if let (Some(tree), Does::Acts(acts)) = (tree, call.does) {
            let taken = trees.entry(tree).or_default();
            for act in acts {
                taken.add(act, &found.ran.args);
            }
        }
    }
    Ok(trees)
}

fn git_calls_that_take(
    asked: &Asked<'_>,
    wanted: fn(&str) -> bool,
) -> anyhow::Result<Vec<(PathBuf, Does)>> {
    let mut calls = Vec::new();
    for found in asked.ran_in_folders() {
        let git_arguments = &found.ran.args;
        let is_wanted = found.ran.program == "git"
            && takes_whole_files(git_arguments)
            && !only_marks_new_files(git_arguments)
            && subcommand(git_arguments).is_some_and(|(name, _)| wanted(name));
        let Some(folder) = found.folder.filter(|_| is_wanted) else {
            continue;
        };
        let Some(call) = what_git_would_do(&found.ran, &folder)? else {
            continue;
        };
        let tree = call.checkout.and_then(|checkout| checkout.work_tree);
        if let Some(tree) = tree.filter(|_| call.does != Does::OnlyReads) {
            calls.push((tree, call.does));
        }
    }
    Ok(calls)
}

fn covered_by_adds(asked: &Asked<'_>) -> anyhow::Result<BTreeMap<PathBuf, BTreeSet<PathBuf>>> {
    let mut trees: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for (tree, does) in git_calls_that_take(asked, |name| STAGES.contains(&name))? {
        let Does::Acts(acts) = does else {
            continue;
        };
        let covered = trees.entry(tree).or_default();
        for act in acts {
            if let Act::Stages {
                files,
                already_staged,
                ..
            } = act
            {
                covered.extend(files.into_iter().chain(already_staged));
            }
        }
    }
    Ok(trees)
}

fn names_in(tree: &Path, git_arguments: &[&str]) -> anyhow::Result<Vec<PathBuf>> {
    let names = Git::new(tree, git_arguments).bytes()?;
    Ok(fields(&names).map(path_of).collect())
}

fn may_have_staged(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    wanted: ChangedBefore,
) -> anyhow::Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let event = asked.event();
    let mut staged = Vec::new();
    for (tree, covered) in covered_by_adds(asked)? {
        let mut files = names_in(&tree, &STAGED_FILES)?;
        files.retain(|file| covered.contains(file));
        let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
        let told = changed_before_each(hand, event.app, &event.session, &whole)?;
        let files: Vec<PathBuf> = files
            .into_iter()
            .zip(told)
            .filter(|(_, told)| *told == wanted)
            .map(|(file, _)| file)
            .collect();
        if !files.is_empty() {
            staged.push((tree, files));
        }
    }
    Ok(staged)
}

fn in_the_last_commit(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Vec<(PathBuf, Vec<PathBuf>)>> {
    let event = asked.event();
    let mut committed = Vec::new();
    let trees: BTreeSet<PathBuf> = git_calls_that_take(asked, |name| name == COMMITS)?
        .into_iter()
        .map(|(tree, _)| tree)
        .collect();
    for tree in trees {
        let files = names_in(&tree, &FILES_OF_THE_LAST_COMMIT)?;
        let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
        let was_changed =
            was_changed_when_the_session_began(hand, event.app, &event.session, &whole)?;
        let files: Vec<PathBuf> = files
            .into_iter()
            .zip(was_changed)
            .filter(|(_, was_changed)| *was_changed)
            .map(|(file, _)| file)
            .collect();
        if !files.is_empty() {
            committed.push((tree, files));
        }
    }
    Ok(committed)
}

fn all_named(found: &[(PathBuf, Vec<PathBuf>)]) -> String {
    let files: Vec<&Path> = found
        .iter()
        .flat_map(|(_, files)| files.iter().map(PathBuf::as_path))
        .collect();
    named(&files)
}

fn how_to_unstage(found: &[(PathBuf, Vec<PathBuf>)], asked: &Asked<'_>) -> String {
    let here = asked.event().folder.canonicalize().ok();
    let lines: Vec<String> = found
        .iter()
        .map(|(tree, files)| {
            let elsewhere = (tree.canonicalize().ok() != here).then_some(tree.as_path());
            let files: Vec<&Path> = files
                .iter()
                .take(OFFERED_AT_MOST)
                .map(PathBuf::as_path)
                .collect();
            line_naming(elsewhere, &["restore", "--staged"], &files)
        })
        .collect();
    format!(
        "wf cannot tell whether they were staged before this call. If git status or git diff --cached showed them as staged before it, leave them. If not, `{}` takes them out of what is staged and leaves the files as they are.",
        lines.join(" && ")
    )
}

fn says_what_untouched_it_took(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let event = asked.event();
    if !anything_was_changed_before(hand, event.app, &event.session)? {
        return Ok(None);
    }
    let staged = may_have_staged(asked, hand, ChangedBefore::AndUntouchedSince)?;
    let committed = in_the_last_commit(asked, hand)?;
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    if !staged.is_empty() {
        happened.push(format!(
            "This may have staged what was changed before this session began and what the session never touched: {}.",
            all_named(&staged)
        ));
        undo.push(how_to_unstage(&staged, asked));
    }
    if !committed.is_empty() {
        happened.push(format!(
            "The last commit holds files that were already changed when this session began, so this call may have committed someone else's changes: {}.",
            all_named(&committed)
        ));
        undo.push(String::from(
            "If this call made that commit and nothing is pushed, git reset --soft HEAD~1 takes it back and keeps every change.",
        ));
    }
    Ok((!happened.is_empty()).then(|| WhatRan {
        happened: happened.join(" "),
        undo: undo.join(" "),
        next_time: String::from(
            "Name the session's own files after git add -- and git commit --. If the earlier changes should go in too, ask the person you work for to commit them.",
        ),
    }))
}

fn says_what_mixed_it_staged(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let event = asked.event();
    if !anything_was_changed_before(hand, event.app, &event.session)? {
        return Ok(None);
    }
    let staged = may_have_staged(asked, hand, ChangedBefore::AndSince)?;
    Ok((!staged.is_empty()).then(|| WhatRan {
        happened: format!(
            "This may have staged files that hold changes from before this session began beside the session's own: {}.",
            all_named(&staged)
        ),
        undo: how_to_unstage(&staged, asked),
        next_time: String::from(
            "Read a file's diff before you stage it, and stage only your own lines with git add -p.",
        ),
    }))
}

struct Sorted<'a> {
    tree: &'a Path,
    is_where_the_session_is: bool,
    taken: &'a Taken,
    own: Vec<&'a Path>,
    untouched: Vec<&'a Path>,
    mixed: Vec<&'a Path>,
    not_known: Vec<&'a Path>,
}

fn found_in_each_tree(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    answer: Answer,
    advises: fn(&Sorted<'_>) -> Option<Advice>,
) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    if !anything_was_changed_before(hand, event.app, &event.session)? {
        return Ok(None);
    }
    let mut all: Option<Advice> = None;
    for (tree, taken) in &taken_by_tree(asked)? {
        let files = taken.files();
        let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
        let told = changed_before_each(hand, event.app, &event.session, &whole)?;
        let those = |wanted: ChangedBefore| {
            files
                .iter()
                .zip(&told)
                .filter(|(_, told)| **told == wanted)
                .map(|(file, _)| *file)
                .collect()
        };
        let sorted = Sorted {
            tree,
            is_where_the_session_is: event.folder.canonicalize().ok() == tree.canonicalize().ok(),
            taken,
            own: those(ChangedBefore::No),
            untouched: those(ChangedBefore::AndUntouchedSince),
            mixed: those(ChangedBefore::AndSince),
            not_known: those(ChangedBefore::NotKnown),
        };
        if let Some(advice) = advises(&sorted) {
            all = Some(match all {
                None => advice,
                Some(before) => Advice {
                    reason: format!("{} {}", before.reason, advice.reason),
                    instead: format!("{} {}", before.instead, advice.instead),
                },
            });
        }
    }
    Ok(all.map(|advice| Found { answer, advice }))
}

fn refuses_the_untouched(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    found_in_each_tree(asked, hand, Answer::Refuse, |sorted| {
        (!sorted.untouched.is_empty()).then(|| Advice {
            reason: format!(
                "It would take in what was changed before this session began and what the session never touched: {}.",
                named(&sorted.untouched)
            ),
            instead: sorted.how_to_take_only_its_own(),
        })
    })
}

fn warns_of_the_mixed(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    found_in_each_tree(asked, hand, Answer::Warn, |sorted| {
        (!sorted.mixed.is_empty()).then(|| Advice {
            reason: format!(
                "Changed before this session began, and again by it, so that taking the whole file takes both: {}.",
                named(&sorted.mixed)
            ),
            instead: sorted.how_to_look_at_the_mixed(),
        })
    })
}

impl Sorted<'_> {
    fn git(&self, does: &[&str], files: &[&Path]) -> String {
        let elsewhere = (!self.is_where_the_session_is).then_some(self.tree);
        line_naming(elsewhere, does, files)
    }

    fn how_to_look_at_the_mixed(&self) -> String {
        let (untracked, tracked): (Vec<&Path>, Vec<&Path>) = self
            .mixed
            .iter()
            .copied()
            .partition(|file| self.taken.untracked.contains(*file));
        let mut says = Vec::new();
        if !tracked.is_empty() {
            says.push(format!(
                "Read `{}`.",
                self.git(
                    &["diff", "HEAD"],
                    &tracked[..tracked.len().min(NAMED_AT_MOST)]
                )
            ));
        }
        if !untracked.is_empty() {
            says.push(format!(
                "Read the whole of {}: git does not track it yet, so `git diff` shows nothing of it, and `git add -p` offers its lines only after `{}`.",
                named(&untracked),
                self.git(&["add", "-N"], &untracked[..untracked.len().min(NAMED_AT_MOST)])
            ));
        }
        says.push(String::from(
            "If some of it is not yours to commit, stage only your lines with `git add -p`, or tell the person you work for that both went in.",
        ));
        says.join(" ")
    }

    fn commit_would_take_the_untouched(&self) -> bool {
        self.untouched
            .iter()
            .any(|file| self.taken.committed.contains(*file))
    }

    fn how_to_take_only_its_own(&self) -> String {
        let mut says = Vec::new();
        if self.own.is_empty() {
            says.push(String::from(
                "Nothing else it would take is known to be only this session's work.",
            ));
        } else if self.own.len() > OFFERED_AT_MOST {
            says.push(format!(
                "Name your own {} files in `git add --` instead of sweeping. The first are {}.",
                self.own.len(),
                named(&self.own)
            ));
            if self.commit_would_take_the_untouched() {
                says.push(format!(
                    "Then commit by naming the same files after `git commit --`, {HOW_TO_COMMIT_THEM}."
                ));
            }
        } else {
            says.push(self.the_lines());
        }
        if !self.mixed.is_empty() {
            says.push(format!(
                "Left out, since they also hold earlier changes: {}.",
                named(&self.mixed)
            ));
        }
        if !self.not_known.is_empty() {
            says.push(format!(
                "Left out, since they may have been there before: {}. Add those you know are yours.",
                named(&self.not_known)
            ));
        }
        says.push(String::from(
            "If the earlier changes should go in too, ask the person you work for to commit them.",
        ));
        says.join(" ")
    }

    fn the_lines(&self) -> String {
        let can_be_added: Vec<&Path> = self
            .own
            .iter()
            .copied()
            .filter(|file| {
                self.taken.staged.contains(*file) || self.tree.join(file).symlink_metadata().is_ok()
            })
            .collect();
        let adds = self.git(&["add"], &can_be_added);
        if !self.commit_would_take_the_untouched() {
            return format!("Take only your own: `{adds}`.");
        }
        let commits = self.git(&["commit"], &self.own);
        let commits = format!("`{commits}`, {HOW_TO_COMMIT_THEM}");
        if can_be_added.is_empty() {
            format!("Commit only your own: {commits}.")
        } else {
            format!("Take only your own: `{adds}`, then {commits}.")
        }
    }
}
