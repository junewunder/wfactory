mod beside;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use together::{Beside, Claim, Compared};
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

use self::beside::{TheirFile, named_with_their_sessions, others_file, shared_file};
use crate::git::{Git, fields, path_of, what_git_would_do};
use crate::git_words::{
    NAMED_AT_MOST, OFFERED_AT_MOST, line_naming, named, names_the_file, subcommand,
};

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

const HOW_TO_TAKE_THE_COMMIT_BACK: &str = "If this call made that commit and nothing is pushed, git reset --soft HEAD~1 takes it back and keeps every change.";

pub fn untouched() -> Guard {
    guard(
        "earlier-edits-untouched",
        Answer::Refuse,
        Advice {
            reason: String::from(
                "This takes in files that this session never touched: they were changed before it began, or another open session is still changing them.",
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
                "This takes in a file that holds changes from before this session began, or of another open session, beside the session's own, or one that may be another open session's.",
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
    commits_what_it_stages: bool,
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
                self.commits_what_it_stages |= !self.staged.is_empty();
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

type FilesInTrees = Vec<(PathBuf, Vec<PathBuf>)>;

fn staged_where_it_adds(asked: &Asked<'_>) -> anyhow::Result<FilesInTrees> {
    let mut staged = Vec::new();
    for (tree, covered) in covered_by_adds(asked)? {
        let mut files = names_in(&tree, &STAGED_FILES)?;
        files.retain(|file| covered.contains(file));
        staged.push((tree, files));
    }
    Ok(staged)
}

fn in_the_last_commit(asked: &Asked<'_>) -> anyhow::Result<FilesInTrees> {
    let trees: BTreeSet<PathBuf> = git_calls_that_take(asked, |name| name == COMMITS)?
        .into_iter()
        .map(|(tree, _)| tree)
        .collect();
    trees
        .into_iter()
        .map(|tree| {
            let files = names_in(&tree, &FILES_OF_THE_LAST_COMMIT)?;
            Ok((tree, files))
        })
        .collect()
}

fn only_those(
    found: &FilesInTrees,
    wanted: impl Fn(&Path, &[PathBuf]) -> anyhow::Result<Vec<bool>>,
) -> anyhow::Result<FilesInTrees> {
    let mut kept = Vec::new();
    for (tree, files) in found {
        let files: Vec<PathBuf> = files
            .iter()
            .zip(wanted(tree, files)?)
            .filter(|(_, is_wanted)| *is_wanted)
            .map(|(file, _)| file.clone())
            .collect();
        if !files.is_empty() {
            kept.push((tree.clone(), files));
        }
    }
    Ok(kept)
}

fn is_named(asked: &Asked<'_>, tree: &Path, file: &Path) -> bool {
    let tree = tree.canonicalize().unwrap_or_else(|_| tree.to_path_buf());
    asked.ran_in_folders().iter().any(|found| {
        let git_arguments = &found.ran.args;
        let folder = found.folder.as_deref();
        found.ran.program == "git"
            && takes_whole_files(git_arguments)
            && folder.is_some_and(|folder| names_the_file(git_arguments, folder, &tree.join(file)))
    })
}

fn whole(tree: &Path, files: &[PathBuf]) -> Vec<PathBuf> {
    files.iter().map(|file| tree.join(file)).collect()
}

fn claims_of(
    beside: &Beside,
    tree: &Path,
    files: &[PathBuf],
    compared: Compared,
) -> anyhow::Result<Vec<Claim>> {
    let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    beside.claims(tree, &files, compared)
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
    let was_changed_before = anything_was_changed_before(hand, event.app, &event.session)?;
    let beside = Beside::of(event, hand)?;
    if !was_changed_before && beside.is_alone() {
        return Ok(None);
    }
    let is_anothers = |compared: Compared| {
        let beside = &beside;
        move |tree: &Path, files: &[PathBuf]| -> anyhow::Result<Vec<bool>> {
            let claims = claims_of(beside, tree, files, compared)?;
            Ok(claims
                .iter()
                .map(|claim| matches!(claim, Claim::Others(_)))
                .collect())
        }
    };
    let without = |anothers: Vec<bool>, earlier: Vec<bool>| {
        let both = earlier.into_iter().zip(anothers);
        both.map(|(is_earlier, is_anothers)| is_earlier && !is_anothers)
            .collect()
    };
    let staged = staged_where_it_adds(asked)?;
    let committed = in_the_last_commit(asked)?;
    let anothers_staged = only_those(&staged, is_anothers(Compared::WithTheLastCommit))?;
    let anothers_committed = only_those(&committed, is_anothers(Compared::WithTheCommitBeforeIt))?;
    let staged = only_those(&staged, |tree, files| {
        let told = changed_before_each(hand, event.app, &event.session, &whole(tree, files))?;
        let untouched = told
            .iter()
            .map(|told| *told == ChangedBefore::AndUntouchedSince);
        let anothers = is_anothers(Compared::WithTheLastCommit)(tree, files)?;
        Ok(without(anothers, untouched.collect()))
    })?;
    let committed = only_those(&committed, |tree, files| {
        let files_there = whole(tree, files);
        let earlier =
            was_changed_when_the_session_began(hand, event.app, &event.session, &files_there)?;
        let anothers = is_anothers(Compared::WithTheCommitBeforeIt)(tree, files)?;
        Ok(without(anothers, earlier))
    })?;
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    if !staged.is_empty() {
        happened.push(format!(
            "This may have staged what was changed before this session began and what the session never touched: {}.",
            all_named(&staged)
        ));
    }
    if !anothers_staged.is_empty() {
        happened.push(format!(
            "This may have staged what another open session is still changing and this one is not known to have changed: {}.",
            all_named(&anothers_staged)
        ));
    }
    if !staged.is_empty() || !anothers_staged.is_empty() {
        undo.push(how_to_unstage(&in_one(staged, anothers_staged), asked));
    }
    if !committed.is_empty() {
        happened.push(format!(
            "The last commit holds files that were already changed when this session began, so this call may have committed someone else's changes: {}.",
            all_named(&committed)
        ));
    }
    if !anothers_committed.is_empty() {
        happened.push(format!(
            "The last commit holds what another open session changed and this one is not known to have, so this call may have committed that session's work: {}.",
            all_named(&anothers_committed)
        ));
    }
    if !committed.is_empty() || !anothers_committed.is_empty() {
        undo.push(HOW_TO_TAKE_THE_COMMIT_BACK.to_owned());
    }
    Ok((!happened.is_empty()).then(|| WhatRan {
        happened: happened.join(" "),
        undo: undo.join(" "),
        next_time: String::from(
            "Name the session's own files after git add -- and git commit --. If the other changes should go in too, ask the person you work for to commit them.",
        ),
    }))
}

fn in_one(some: FilesInTrees, more: FilesInTrees) -> FilesInTrees {
    let mut trees: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for (tree, files) in some.into_iter().chain(more) {
        trees.entry(tree).or_default().extend(files);
    }
    trees.into_iter().collect()
}

fn says_what_mixed_it_staged(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let event = asked.event();
    let was_changed_before = anything_was_changed_before(hand, event.app, &event.session)?;
    let beside = Beside::of(event, hand)?;
    if !was_changed_before && beside.is_alone() {
        return Ok(None);
    }
    let all = staged_where_it_adds(asked)?;
    let claims = |tree: &Path, files: &[PathBuf]| {
        claims_of(&beside, tree, files, Compared::WithTheLastCommit)
    };
    let shared = only_those(&all, |tree, files| {
        let claims = claims(tree, files)?;
        Ok(claims
            .iter()
            .map(|claim| matches!(claim, Claim::Shared(_)))
            .collect())
    })?;
    let staged = only_those(&all, |tree, files| {
        let told = changed_before_each(hand, event.app, &event.session, &whole(tree, files))?;
        let claims = claims(tree, files)?;
        Ok(told
            .iter()
            .zip(claims)
            .map(|(told, claim)| {
                *told == ChangedBefore::AndSince
                    && !matches!(claim, Claim::Shared(_) | Claim::Others(_))
            })
            .collect())
    })?;
    let doubtful = only_those(&all, |tree, files| {
        let told = changed_before_each(hand, event.app, &event.session, &whole(tree, files))?;
        let claims = claims(tree, files)?;
        Ok(files
            .iter()
            .zip(told.iter().zip(claims))
            .map(|(file, (told, claim))| {
                claim == Claim::OwnOrAnothers
                    && matches!(told, ChangedBefore::No | ChangedBefore::NotKnown)
                    && !is_named(asked, tree, file)
            })
            .collect())
    })?;
    let last_commit = in_the_last_commit(asked)?;
    let committed = |is_wanted: fn(&Claim) -> bool| {
        only_those(&last_commit, |tree, files| {
            let claims = claims_of(&beside, tree, files, Compared::WithTheCommitBeforeIt)?;
            let there = whole(tree, files);
            let earlier =
                was_changed_when_the_session_began(hand, event.app, &event.session, &there)?;
            Ok(files
                .iter()
                .zip(claims.iter().zip(earlier))
                .map(|(file, (claim, is_earlier))| {
                    is_wanted(claim)
                        && !is_earlier
                        && (*claim != Claim::OwnOrAnothers || !is_named(asked, tree, file))
                })
                .collect())
        })
    };
    let shared_committed = committed(|claim| matches!(claim, Claim::Shared(_)))?;
    let doubtful_committed = committed(|claim| *claim == Claim::OwnOrAnothers)?;
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    if !staged.is_empty() {
        happened.push(format!(
            "This may have staged files that hold changes from before this session began beside the session's own: {}.",
            all_named(&staged)
        ));
    }
    if !shared.is_empty() {
        happened.push(format!(
            "This may have staged files that hold changes of another open session beside the session's own: {}.",
            all_named(&shared)
        ));
    }
    if !doubtful.is_empty() {
        happened.push(format!(
            "This may have staged files that changed while calls of this session and of another open one ran, so that they may be the other session's: {}.",
            all_named(&doubtful)
        ));
    }
    if !happened.is_empty() {
        let all_staged = in_one(in_one(staged, shared), doubtful);
        undo.push(how_to_unstage(&all_staged, asked));
    }
    if !shared_committed.is_empty() {
        happened.push(format!(
            "The last commit holds files with changes of another open session beside the session's own: {}.",
            all_named(&shared_committed)
        ));
    }
    if !doubtful_committed.is_empty() {
        happened.push(format!(
            "The last commit holds files that changed while calls of this session and of another open one ran, so that they may be the other session's: {}.",
            all_named(&doubtful_committed)
        ));
    }
    if !shared_committed.is_empty() || !doubtful_committed.is_empty() {
        undo.push(HOW_TO_TAKE_THE_COMMIT_BACK.to_owned());
    }
    Ok((!happened.is_empty()).then(|| WhatRan {
        happened: happened.join(" "),
        undo: undo.join(" "),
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
    others: Vec<TheirFile<'a>>,
    shared: Vec<TheirFile<'a>>,
    perhaps_anothers: Vec<&'a Path>,
    swept_perhaps_anothers: Vec<&'a Path>,
    not_noted: Vec<&'a Path>,
}

fn found_in_each_tree(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    answer: Answer,
    advises: fn(&Sorted<'_>) -> Option<Advice>,
) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    let was_changed_before = anything_was_changed_before(hand, event.app, &event.session)?;
    let beside = Beside::of(event, hand)?;
    if !was_changed_before && beside.is_alone() {
        return Ok(None);
    }
    let mut all: Option<Advice> = None;
    for (tree, taken) in &taken_by_tree(asked)? {
        let files = taken.files();
        let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
        let told = changed_before_each(hand, event.app, &event.session, &whole)?;
        let claims = beside.claims(tree, &files, Compared::WithTheLastCommit)?;
        let mut sorted = Sorted {
            tree,
            is_where_the_session_is: event.folder.canonicalize().ok() == tree.canonicalize().ok(),
            taken,
            own: Vec::new(),
            untouched: Vec::new(),
            mixed: Vec::new(),
            not_known: Vec::new(),
            others: Vec::new(),
            shared: Vec::new(),
            perhaps_anothers: Vec::new(),
            swept_perhaps_anothers: Vec::new(),
            not_noted: Vec::new(),
        };
        let notes_decide = claims.iter().any(Claim::is_by_another);
        for ((file, told), claim) in files.into_iter().zip(told).zip(&claims) {
            sorted.others.extend(others_file(file, claim));
            sorted.shared.extend(shared_file(file, claim));
            let goes_to = match (claim, told) {
                (Claim::Others(_) | Claim::Shared(_), _) => continue,
                (_, ChangedBefore::AndUntouchedSince) => &mut sorted.untouched,
                (_, ChangedBefore::AndSince) => &mut sorted.mixed,
                (Claim::OwnOrAnothers, _) => &mut sorted.perhaps_anothers,
                (Claim::Own, _) => &mut sorted.own,
                (Claim::NoSessions, ChangedBefore::NotKnown) => &mut sorted.not_known,
                (Claim::NoSessions, ChangedBefore::No) if notes_decide => &mut sorted.not_noted,
                (Claim::NoSessions, ChangedBefore::No) => &mut sorted.own,
            };
            goes_to.push(file);
        }
        sorted.swept_perhaps_anothers = sorted
            .perhaps_anothers
            .iter()
            .copied()
            .filter(|file| !is_named(asked, tree, file))
            .collect();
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
        sorted.is_refused().then(|| Advice {
            reason: sorted.why_it_is_refused(),
            instead: sorted.how_to_take_only_its_own(),
        })
    })
}

fn warns_of_the_mixed(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    found_in_each_tree(asked, hand, Answer::Warn, |sorted| {
        let warns_of_the_shared = !sorted.shared.is_empty() && !sorted.is_refused();
        let warns_of_the_doubtful =
            !sorted.swept_perhaps_anothers.is_empty() && !sorted.is_refused();
        let mut to_read = sorted.mixed.clone();
        let mut reasons = Vec::new();
        let mut instead = Vec::new();
        if !sorted.mixed.is_empty() {
            reasons.push(format!(
                "Changed before this session began, and again by it, so that taking the whole file takes both: {}.",
                named(&sorted.mixed)
            ));
        }
        if warns_of_the_doubtful {
            reasons.push(format!(
                "Changed while calls of this session and of another open one ran, so that it may be the other session's: {}.",
                named(&sorted.swept_perhaps_anothers)
            ));
            to_read.extend(&sorted.swept_perhaps_anothers);
        }
        if !to_read.is_empty() {
            instead.push(sorted.how_to_look_at(&to_read));
        }
        if warns_of_the_shared {
            reasons.push(sorted.what_is_shared());
            instead.push(String::from(
                "If the other session's part should not go in yet, leave the file out until that session has committed it. Otherwise tell the person you work for that both went in.",
            ));
        }
        (!reasons.is_empty()).then(|| Advice {
            reason: reasons.join(" "),
            instead: instead.join(" "),
        })
    })
}

impl Sorted<'_> {
    fn git(&self, does: &[&str], files: &[&Path]) -> String {
        let elsewhere = (!self.is_where_the_session_is).then_some(self.tree);
        line_naming(elsewhere, does, files)
    }

    fn how_to_look_at(&self, files: &[&Path]) -> String {
        let (untracked, tracked): (Vec<&Path>, Vec<&Path>) = files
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

    fn is_refused(&self) -> bool {
        !self.untouched.is_empty() || !self.others.is_empty()
    }

    fn why_it_is_refused(&self) -> String {
        let mut says = Vec::new();
        if !self.untouched.is_empty() {
            says.push(format!(
                "It would take in what was changed before this session began and what the session never touched: {}.",
                named(&self.untouched)
            ));
        }
        if !self.others.is_empty() {
            says.push(format!(
                "It would take in what another open session is still changing and this one is not known to have changed: {}.",
                named_with_their_sessions(&self.others)
            ));
        }
        if !self.shared.is_empty() {
            says.push(self.what_is_shared());
        }
        says.join(" ")
    }

    fn what_is_shared(&self) -> String {
        format!(
            "Shared, since this session and another open one both changed it: {}. A shared file cannot be divided here, so taking it takes both.",
            named_with_their_sessions(&self.shared)
        )
    }

    fn needs_a_commit_that_names_files(&self) -> bool {
        let others = self.others.iter().map(|file| &file.path);
        self.taken.commits_what_it_stages
            || self
                .untouched
                .iter()
                .chain(others)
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
            if self.needs_a_commit_that_names_files() {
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
        if !self.shared.is_empty() {
            let shared: Vec<&Path> = self.shared.iter().map(|file| file.path).collect();
            says.push(format!(
                "Left out, since they are shared: {}. Take them once the other session has committed its part, or ask the person you work for.",
                named(&shared)
            ));
        }
        if !self.perhaps_anothers.is_empty() {
            says.push(format!(
                "Left out, since they changed while calls of this session and of another ran: {}. Add those you know are yours.",
                named(&self.perhaps_anothers)
            ));
        }
        if !self.not_noted.is_empty() {
            says.push(format!(
                "Left out, since no open session is known to have changed them: {}. Add those you know are yours.",
                named(&self.not_noted)
            ));
        }
        if !self.untouched.is_empty() {
            says.push(String::from(
                "If the earlier changes should go in too, ask the person you work for to commit them.",
            ));
        }
        if !self.others.is_empty() {
            says.push(String::from(
                "Leave the other session's files as they are, for it to commit.",
            ));
        }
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
        if !self.needs_a_commit_that_names_files() {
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
