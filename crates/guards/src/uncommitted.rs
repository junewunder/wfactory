mod after;
mod committed;
mod counted;
mod deleted;
mod on_the_default;

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};
use wf::report::shell::git::{Act, Does};
use wf::report::shell::{Ran, RanIn, WHERE_THE_CHECKOUT_BEGINS, in_the_checkout_around, pipelines};

use self::after::says_what_it_may_have_deleted;
use self::committed::{Commit, CommittedFirst};
use self::counted::Counted;
use self::deleted::{Deleted, LostCommits, LostTree, deletes, deletes_a_tag};
use crate::git::{Git, fields, is_an_unclear_list, path_of, what_git_would_do};
use crate::git_words::{NAMED_AT_MOST, subcommand};
use crate::in_time::in_time;
use crate::kept::{self, Before};

pub const MOST_UNTRACKED_BYTES: u64 = 200 * BYTES_IN_A_MEGABYTE;
const BYTES_IN_A_MEGABYTE: u64 = 1_000_000;
const LARGEST_NAMED: usize = 5;
const NOT_KEPT_NAMED: usize = 5;
const HERE: &[u8] = b"./";
const RUNS_A_SCRIPT: [&str; 8] = [
    "bash", "sh", "zsh", "dash", "eval", "find", "flock", "watch",
];
const FILLED_IN_BY_THE_SHELL: [char; 3] = ['$', '`', '{'];
const RUNS_AGAIN_OR_LATER: [&str; 3] = ["done", "function", "trap"];
const DEFINES_A_FUNCTION: &str = "()";
const READS_NO_OTHER_TREE: [&str; 3] = ["HEAD", "@", "."];
const IGNORED_IT_MAY_OVERWRITE: &str = "ignored files that the revision it names tracks";
const A_COMMIT_IT_MAKES: &str = "it also deletes a commit it makes first, and wf cannot find the files of that commit before the call runs";
const UNTRACKED_IT_MAY_OVERWRITE: &str = "untracked files that the revision it names tracks, as all untracked files are over the limit of";

pub fn guard() -> Guard {
    Guard {
        name: String::from("uncommitted"),
        stops: Pattern::Where(may_discard),
        answer: Answer::Warn,
        advice: Advice {
            reason: String::from(
                "This git command discards uncommitted work, or a branch or work tree that may hold the only copy of some commits.",
            ),
            instead: String::from(
                "Get it back with kept restore, which kept list names a copy for.",
            ),
        },
        examples: Examples {
            stopped: [
                "git reset --hard",
                "git reset -q --hard HEAD~1",
                "git checkout -- src/a.rs",
                "git checkout main",
                "cd ../b && git checkout .",
                "git restore .",
                "git restore --staged --worktree a",
                "git -C ../b clean -fd",
                "git switch --discard-changes main",
                "git rm -rf old",
                "git clean -fd -ename",
                "git branch -D fix",
                "git branch -dr origin/fix",
                "git branch | grep fix | xargs git branch -D",
                "git update-ref -d refs/heads/fix",
                "git push origin --delete fix",
                "git push origin :fix",
                "git worktree remove --force ../b",
                "git -C ../b worktree remove ../c",
                "bash -c 'git clean -fdx'",
                "!(git reset --hard)",
                "((git reset --hard) || true)",
                "flock build.lock git reset --hard",
                "git ls-files -m | xargs git checkout --",
                "find . -name a -exec git checkout -- {} +",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git reset HEAD~1",
                "git reset --soft HEAD~1",
                "git restore --staged a",
                "git restore -S a",
                "git switch main",
                "git checkout -b fix",
                "git rm old",
                "git clean -nd old",
                "git branch -a",
                "git branch -m fix",
                "git push origin fix",
                "git push origin a:b",
                "git tag -d v1",
                "git worktree add ../b",
                "git worktree list",
                "git commit -m 'git branch -D fix'",
                "git clean -fd --dry-run",
                "git rm -rfn old",
                "git commit -m 'git reset --hard'",
                "echo git clean -fd",
                "ssh host git reset --hard",
                "docker exec box git clean -fd",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(copies_what_is_lost),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_what_it_may_have_discarded)),
        at_git: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Discards {
    Never,
    Perhaps,
    Always,
}

struct Flags<'a>(&'a [String]);

impl Flags<'_> {
    fn before_the_dashes(&self) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .map(String::as_str)
            .take_while(|arg| *arg != "--")
    }

    fn long(&self, start: &str) -> bool {
        self.before_the_dashes().any(|arg| arg.starts_with(start))
    }

    fn times_short(&self, letter: char) -> usize {
        self.before_the_dashes()
            .filter_map(|arg| arg.strip_prefix('-'))
            .filter(|letters| !letters.starts_with('-'))
            .map(|letters| letters.matches(letter).count())
            .sum()
    }

    fn short(&self, letter: char) -> bool {
        self.times_short(letter) > 0
    }

    fn is_a_dry_run(&self, takes_a_value: Option<TakesAValue>) -> bool {
        let mut is_dry = false;
        let mut words = self.before_the_dashes();
        while let Some(word) = words.next() {
            if word.starts_with("--d") {
                is_dry = true;
            } else if word.starts_with("--no-d") {
                is_dry = false;
            } else if takes_a_value.is_some_and(|option| word == option.long) {
                words.next();
            } else if let Some(letters) =
                word.strip_prefix('-').filter(|rest| !rest.starts_with('-'))
            {
                let value_at = takes_a_value.and_then(|option| letters.find(option.short));
                let flags = &letters[..value_at.unwrap_or(letters.len())];
                let shown = flags.split(FILLED_IN_BY_THE_SHELL).next();
                is_dry |= shown.is_some_and(|shown| shown.contains('n'));
                if value_at.is_some_and(|at| at + 1 == letters.len()) {
                    words.next();
                }
            }
        }
        is_dry
    }
}

#[derive(Clone, Copy)]
struct TakesAValue {
    short: char,
    long: &'static str,
}

const EXCLUDES: TakesAValue = TakesAValue {
    short: 'e',
    long: "--exclude",
};

fn readings(ran: &Ran) -> [&[String]; 2] {
    [&ran.args, &ran.args_as_sh_splits_them]
}

fn is_one_of(ran: &Ran, names: &[&str]) -> bool {
    readings(ran)
        .into_iter()
        .filter_map(subcommand)
        .any(|(name, _)| names.contains(&name))
}

fn may_have(ran: &Ran, has: impl Fn(&Flags<'_>) -> bool) -> bool {
    readings(ran)
        .into_iter()
        .filter_map(subcommand)
        .any(|(_, args)| has(&Flags(args)))
}

pub(crate) fn always_discards(ran: &Ran) -> bool {
    discards(ran) == Discards::Always
}

fn discards(ran: &Ran) -> Discards {
    let [whole, split] = readings(ran).map(discards_with);
    whole.max(split)
}

fn discards_with(git_arguments: &[String]) -> Discards {
    let Some((name, args)) = subcommand(git_arguments) else {
        return Discards::Never;
    };
    let flags = Flags(args);
    let long = |start: &str| flags.long(start);
    let short = |letter: char| flags.short(letter);
    let is_forced = || short('f') || args.iter().any(|arg| arg == "--force");
    let when = |discards: bool| {
        if discards {
            Discards::Always
        } else {
            Discards::Never
        }
    };
    match name {
        "clean" => when(!flags.is_a_dry_run(Some(EXCLUDES))),
        "reset" => when(long("--h") || long("--me")),
        "restore" => when(!(long("--st") || short('S')) || long("--w") || short('W')),
        "switch" => when(is_forced() || long("--di")),
        "rm" => when(is_forced() && !flags.is_a_dry_run(None)),
        "checkout" if is_forced() || args.iter().any(|arg| arg == "--" || arg == ".") => {
            Discards::Always
        }
        "checkout" if short('b') || short('B') || long("--orphan") => Discards::Never,
        "checkout" => Discards::Perhaps,
        _ => Discards::Never,
    }
}

fn may_move_refs(ran: &Ran) -> bool {
    ran.program == "git"
        && readings(ran)
            .into_iter()
            .filter_map(subcommand)
            .any(|(name, args)| match name {
                "fetch" | "pull" => true,
                "remote" => args
                    .iter()
                    .find(|arg| !arg.starts_with('-'))
                    .is_some_and(|action| action == "update"),
                _ => false,
            })
}

fn may_write_another_tree(ran: &Ran) -> bool {
    readings(ran)
        .into_iter()
        .filter_map(subcommand)
        .any(|(name, args)| {
            let flags = Flags(args);
            let mut operands = flags
                .before_the_dashes()
                .filter(|arg| *arg == "-" || !arg.starts_with('-'));
            let names_a_tree = operands
                .next()
                .is_some_and(|first| !READS_NO_OTHER_TREE.contains(&first));
            match name {
                "reset" => names_a_tree && flags.long("--h"),
                "switch" => names_a_tree,
                "restore" => flags.short('s') || flags.long("--so"),
                "checkout" => {
                    let has_paths = operands.next().is_some()
                        || args.iter().any(|arg| arg == "--")
                        || flags.long("--pathspec-from");
                    names_a_tree && (has_paths || flags.short('f') || flags.long("--fo"))
                }
                _ => false,
            }
        })
}

fn may_discard(asked: &Asked<'_>) -> bool {
    asked
        .ran()
        .iter()
        .filter(|ran| ran.program == "git")
        .any(|ran| discards(ran) != Discards::Never || deletes(ran))
}

fn says_what_it_may_have_discarded(
    asked: &Asked<'_>,
    _: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let mut may_have_discarded = false;
    for found in asked.ran_in_folders() {
        may_have_discarded |= found.ran.program == "git"
            && match discards(&found.ran) {
                Discards::Never => false,
                Discards::Always => true,
                Discards::Perhaps => was_about_files(&found)?,
            };
    }
    let discarded = may_have_discarded.then(|| WhatRan {
        happened: String::from(
            "This git command may have discarded uncommitted work, and wf made no copy of it.",
        ),
        undo: String::from(
            "What was once staged can still be found with git fsck --lost-found. Tell the person which other changes are gone.",
        ),
        next_time: String::from(
            "Look with git status first, and commit what is to be kept or copy it elsewhere.",
        ),
    });
    let deleted = says_what_it_may_have_deleted(asked);
    Ok(discarded.into_iter().chain(deleted).reduce(both))
}

fn both(one: WhatRan, other: WhatRan) -> WhatRan {
    WhatRan {
        happened: format!("{} {}", one.happened, other.happened),
        undo: format!("{} {}", one.undo, other.undo),
        next_time: format!("{} {}", one.next_time, other.next_time),
    }
}

fn was_about_files(found: &RanIn) -> anyhow::Result<bool> {
    let Some(folder) = &found.folder else {
        return Ok(true);
    };
    let only_the_shell_knows = found
        .ran
        .args
        .iter()
        .any(|arg| arg.contains(FILLED_IN_BY_THE_SHELL));
    if only_the_shell_knows || may_have(&found.ran, |flags| flags.long("--pathspec-from")) {
        return Ok(true);
    }
    let does = what_git_would_do(&found.ran, folder)?.map(|call| call.does);
    Ok(match does {
        Some(Does::Acts(acts)) => acts.iter().any(|act| matches!(act, Act::Discards { .. })),
        Some(Does::Unknown) => found.ran.args != found.ran.args_as_sh_splits_them,
        _ => false,
    })
}

fn copies_what_is_lost(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    let call = Call {
        ran: asked.ran().to_vec(),
        folder: event.folder.clone(),
        session: event.session.clone(),
        command: asked.command().unwrap_or_default().to_owned(),
        with_scripts: asked.command_and_scripts().unwrap_or_default(),
        goes_into_a_script: asked.goes_into_a_script(),
        only_judges: asked.is_only_to_find_the_line(),
        most_untracked: MOST_UNTRACKED_BYTES,
        now: hand.now(),
    };
    Ok(match asked.time_left() {
        Some(left) => in_time(left, move |_| call.answer()),
        None => call.answer(),
    }
    .unwrap_or_else(|error| Some(no_copy(&format!("{error:#}")))))
}

fn no_copy(why: &str) -> Found {
    let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
    Found {
        answer: Answer::Warn,
        advice: Advice {
            reason: format!("wf made no copy of what this git command may discard: {why}."),
            instead: String::from("What it discards cannot be brought back with kept restore."),
        },
    }
}

struct Call {
    ran: Vec<Ran>,
    folder: PathBuf,
    session: String,
    command: String,
    with_scripts: String,
    goes_into_a_script: bool,
    only_judges: bool,
    most_untracked: u64,
    now: Timestamp,
}

#[derive(Default)]
struct Lost {
    in_checkouts: BTreeMap<PathBuf, LostHere>,
    deleted: Deleted,
    somewhere_unknown: bool,
    a_commit_it_makes: bool,
    unclear_trees: BTreeSet<String>,
}

enum Judged {
    TooLarge(Found),
    Loses(Losses),
}

struct Losses {
    in_checkouts: BTreeMap<PathBuf, LostHere>,
    deleted: Vec<deleted::LostHere>,
    not_judged: Vec<Found>,
    somewhere_unknown: bool,
    a_commit_it_makes: bool,
}

#[derive(Default)]
struct LostHere {
    discarded: BTreeSet<PathBuf>,
    untracked: BTreeSet<PathBuf>,
    staged_or_unstaged_first: BTreeSet<PathBuf>,
    may_be_overwritten: BTreeSet<PathBuf>,
    may_overwrite_uncopied: Vec<String>,
    ignored: Vec<String>,
    may_stage_ignored_first: bool,
    may_lose_ignored: bool,
    is_acted_on: bool,
    with_its_tree: Option<LostTree>,
}

impl Call {
    fn answer(&self) -> anyhow::Result<Option<Found>> {
        match self.judged()? {
            Judged::TooLarge(refused) => Ok(Some(refused)),
            Judged::Loses(_) if self.only_judges => Ok(None),
            Judged::Loses(losses) => Ok(self.keeps(losses)),
        }
    }

    fn judged(&self) -> anyhow::Result<Judged> {
        let mut lost = self.lost()?;
        lost.in_checkouts.retain(|_, here| here.is_acted_on);
        let order_is_unknown = self.may_run_out_of_order();
        let unclear = std::mem::take(&mut lost.unclear_trees);
        let mut not_judged: Vec<Found> = unclear.iter().map(|why| no_copy(why)).collect();
        let mut deleted = Vec::new();
        let copied_anyway: BTreeSet<PathBuf> = lost
            .in_checkouts
            .iter()
            .filter(|(_, here)| !(here.discarded.is_empty() && here.untracked.is_empty()))
            .map(|(top, _)| top.clone())
            .collect();
        for found in std::mem::take(&mut lost.deleted).lost(&copied_anyway) {
            let mut found = match found {
                Ok(found) => found,
                Err(error) => {
                    not_judged.push(no_copy(&format!("{error:#}")));
                    continue;
                }
            };
            for tree in std::mem::take(&mut found.trees) {
                let here = lost.in_checkouts.entry(tree.path.clone()).or_default();
                here.act_on();
                here.discarded.extend(tree.files.iter().cloned());
                here.untracked.extend(tree.untracked.iter().cloned());
                here.with_its_tree = Some(tree);
            }
            deleted.push(found);
        }
        for (top, here) in &mut lost.in_checkouts {
            if order_is_unknown {
                here.act_on();
            }
            here.leave_out_ignored(top)?;
            here.copy_what_may_be_overwritten_within(self.most_untracked, top)?;
            if let Some(refused) = here.larger_than(self.most_untracked, top)? {
                return Ok(Judged::TooLarge(refused));
            }
        }
        Ok(Judged::Loses(Losses {
            in_checkouts: lost.in_checkouts,
            deleted,
            not_judged,
            somewhere_unknown: lost.somewhere_unknown,
            a_commit_it_makes: lost.a_commit_it_makes,
        }))
    }

    fn keeps(&self, lost: Losses) -> Option<Found> {
        let mut told = lost.not_judged;
        for found in lost.deleted {
            if let Some(commits) = &found.commits {
                let kept = self.keep_commits(commits).map(|mut kept| {
                    let on_the_default = found.told_of_changes_on_the_default(commits);
                    kept.advice.reason.push_str(&on_the_default);
                    kept
                });
                told.push(kept.unwrap_or_else(|error| no_copy(&format!("{error:#}"))));
            }
            told.extend(found.not_known.iter().map(|why| no_copy(why)));
        }
        for (top, here) in lost.in_checkouts {
            if here.may_lose_ignored {
                told.push(no_copy(
                    "it may stage ignored files first, by a name only the shell knows",
                ));
            }
            let kept = self.keep(&top, here);
            told.extend(kept.unwrap_or_else(|error| Some(no_copy(&format!("{error:#}")))));
        }
        if lost.somewhere_unknown {
            told.push(no_copy("its text does not say which checkout it acts in"));
        }
        if lost.a_commit_it_makes {
            told.push(no_copy(A_COMMIT_IT_MAKES));
        }
        joined(told)
    }

    fn keep(&self, top: &Path, here: LostHere) -> anyhow::Result<Option<Found>> {
        let files = here.files_to_copy();
        let uncopied = here.may_overwrite_uncopied;
        let mut not_kept = uncopied.clone();
        let mut lost_with_its_tree = Vec::new();
        if let Some(tree) = &here.with_its_tree {
            lost_with_its_tree.clone_from(&tree.lost_with_it);
            not_kept.extend(tree.lost_with_it.iter().cloned());
        }
        not_kept.extend(here.ignored);
        let (made_again_with, commits) = match here.with_its_tree {
            Some(tree) => {
                let named: Vec<String> = tree
                    .ignored
                    .into_iter()
                    .filter(|name| !not_kept.contains(name))
                    .collect();
                not_kept.extend(named);
                (Some(tree.made_again_with), tree.commits)
            }
            None => (None, None),
        };
        let before = Before {
            checkout: top.to_string_lossy().into_owned(),
            session: self.session.clone(),
            command: self.command.clone(),
            not_kept,
            commits: commits.as_ref().map_or(0, |commits| commits.count),
            branches: commits
                .as_ref()
                .map(|commits| commits.branches.clone())
                .unwrap_or_default(),
            made_again_with,
        };
        let tips = commits.map(|commits| commits.tips).unwrap_or_default();
        let Some(copy) = kept::keep(top, &files, &tips, before, self.now)? else {
            let mut why = Vec::new();
            if !uncopied.is_empty() {
                why.push(format!("it may overwrite {}", uncopied.join(", and ")));
            }
            if !lost_with_its_tree.is_empty() {
                let named: Vec<&str> = lost_with_its_tree.iter().map(String::as_str).collect();
                why.push(format!(
                    "in {} it deletes {}",
                    top.display(),
                    some_of(&named)
                ));
            }
            return Ok((!why.is_empty()).then(|| no_copy(&why.join(", and "))));
        };
        self.drop_old_copies(top);
        let mut command = restores(&copy.id, &copy.before.checkout)?;
        if let Some(makes_it) = &copy.before.made_again_with {
            command = format!("{makes_it} && {command}");
        }
        let not_kept = &copy.before.not_kept;
        let not_kept = if not_kept.is_empty() {
            String::new()
        } else {
            let more = not_kept.len().saturating_sub(NOT_KEPT_NAMED);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            let named = not_kept[..not_kept.len().min(NOT_KEPT_NAMED)].join(", ");
            format!(" Not in the copy: {named}{more}.")
        };
        let count = copy.files.len();
        let files = format!(
            "{count} uncommitted file{}",
            if count == 1 { "" } else { "s" }
        );
        let commits = format!("{} found nowhere else", in_commits(copy.before.commits));
        let did = match (count, copy.before.commits) {
            (_, 0) => format!("copied {files}"),
            (0, _) => format!("kept {commits}"),
            _ => format!("copied {files} and kept {commits}"),
        };
        Ok(Some(Found {
            answer: Answer::Warn,
            advice: Advice {
                reason: format!(
                    "wf {did} in {} before this git command.",
                    copy.before.checkout
                ),
                instead: format!("To get what it discards back, run: {command}{not_kept}"),
            },
        }))
    }

    fn keep_commits(&self, lost: &LostCommits) -> anyhow::Result<Found> {
        let place = lost.place.to_string_lossy().into_owned();
        let before = Before {
            checkout: place.clone(),
            session: self.session.clone(),
            command: self.command.clone(),
            commits: lost.count,
            branches: lost.branches.clone(),
            ..Before::default()
        };
        let copy = kept::keep(&lost.place, &BTreeSet::new(), &lost.tips, before, self.now)?
            .context("no commit was there to keep")?;
        self.drop_old_copies(&lost.place);
        let names: Vec<&str> = lost
            .branches
            .iter()
            .map(|kept| kept.name.as_str())
            .collect();
        Ok(Found {
            answer: Answer::Warn,
            advice: Advice {
                reason: format!(
                    "wf kept {} of {} that no other branch, tag or remote-tracking ref holds.",
                    in_commits(lost.count),
                    some_of(&names)
                ),
                instead: format!(
                    "To get {} back as {}, run: {}",
                    if lost.count == 1 { "it" } else { "them" },
                    if names.len() == 1 {
                        "a branch"
                    } else {
                        "branches"
                    },
                    restores(&copy.id, &place)?
                ),
            },
        })
    }

    fn drop_old_copies(&self, top: &Path) {
        if let Err(error) = kept::drop_old(top, self.now) {
            tracing::warn!(name: "kept.not_dropped", error = format!("{error:#}"), "kept.not_dropped");
        }
    }

    fn lost(&self) -> anyhow::Result<Lost> {
        let mut lost = Lost::default();
        let counted = Counted::in_loops_of(&pipelines(&self.with_scripts));
        let mut folders = Folders::from(&self.folder, self.leaves_a_folder_again());
        let mut refs_may_have_moved =
            self.may_run_out_of_order() && self.ran.iter().any(may_move_refs);
        let deletes_something = self.ran.iter().any(deletes);
        let mut first = CommittedFirst::default();
        for ran in &self.ran {
            refs_may_have_moved |= may_move_refs(ran);
            if matches!(ran.program.as_str(), "cd" | "pushd" | "popd") {
                folders.follow(ran);
                continue;
            }
            if ran.program != "git" {
                continue;
            }
            if deletes(ran) || deletes_a_tag(ran) {
                if folders.is_lost {
                    lost.somewhere_unknown |= deletes(ran);
                    if !folders.may_be_in_any {
                        continue;
                    }
                }
                for ran in counted.each_time(ran) {
                    for folder in folders.git_may_run_in() {
                        match lost.deleted.add(&ran, folder, &first) {
                            Ok(Some(taken)) => lost.lose_commits(first.lose_to(taken)),
                            Ok(None) => lost.somewhere_unknown = true,
                            Err(unclear) if is_an_unclear_list(&unclear) => {
                                lost.unclear_trees.insert(unclear.to_string());
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
                continue;
            }
            if deletes_something
                && is_one_of(ran, &["switch", "checkout", "branch", "commit"])
                && (!folders.is_lost || folders.may_be_in_any)
            {
                for folder in folders.git_may_run_in() {
                    first.follow(ran, folder, &lost.in_checkouts)?;
                }
            }
            let discards = discards(ran);
            let changes_the_index = is_one_of(ran, &["add", "stage", "reset", "rm", "restore"]);
            if discards == Discards::Never && !changes_the_index {
                continue;
            }
            let is_filled_in = ran
                .args
                .iter()
                .any(|arg| arg.contains(FILLED_IN_BY_THE_SHELL));
            if folders.is_lost {
                lost.somewhere_unknown |= discards == Discards::Always;
                if !folders.may_be_in_any {
                    continue;
                }
            }
            for folder in folders.git_may_run_in() {
                lost.add(ran, folder, discards, is_filled_in, refs_may_have_moved)?;
            }
        }
        if self.may_run_out_of_order() {
            for commits in first.lose_to_all_again() {
                lost.lose_commits(commits);
            }
        }
        Ok(lost)
    }

    fn may_run_out_of_order(&self) -> bool {
        self.with_scripts.contains(DEFINES_A_FUNCTION)
            || self
                .with_scripts
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| RUNS_AGAIN_OR_LATER.contains(&word))
    }

    fn leaves_a_folder_again(&self) -> bool {
        let text = self.with_scripts.replace(WHERE_THE_CHECKOUT_BEGINS, "");
        let mut before = None;
        let opens_a_subshell = text.chars().any(|c| {
            let opens =
                c == '(' && matches!(before, None | Some(';' | '&' | '|' | '(' | '{' | '$'));
            before = match c {
                '\n' => Some(';'),
                c if c.is_whitespace() => before,
                c => Some(c),
            };
            opens
        });
        opens_a_subshell
            || self.goes_into_a_script
            || text.contains('`')
            || self
                .ran
                .iter()
                .any(|ran| RUNS_A_SCRIPT.contains(&ran.program.as_str()))
    }
}

impl Lost {
    fn lose_commits(&mut self, lost: committed::Lost) {
        self.a_commit_it_makes |= lost.one_is_somewhere_unknown;
        for commit in lost.commits {
            let Commit {
                checkout,
                files,
                may_hold_ignored,
                is_an_amend,
                ..
            } = commit;
            self.a_commit_it_makes |= files.is_empty() && !may_hold_ignored && !is_an_amend;
            let here = self.in_checkouts.entry(checkout).or_default();
            here.is_acted_on = true;
            here.may_lose_ignored |= may_hold_ignored;
            here.discarded.extend(files);
        }
    }

    fn add(
        &mut self,
        ran: &Ran,
        folder: &Path,
        discards: Discards,
        is_filled_in: bool,
        refs_may_have_moved: bool,
    ) -> anyhow::Result<()> {
        let Some(call) = what_git_would_do(ran, folder)? else {
            return Ok(());
        };
        let Some(top) = call.checkout.and_then(|checkout| checkout.work_tree) else {
            let is_unclear = is_filled_in || ran.args != ran.args_as_sh_splits_them;
            self.somewhere_unknown |= is_unclear && discards == Discards::Always;
            return Ok(());
        };
        let here = self.in_checkouts.entry(top.clone()).or_default();
        if discards == Discards::Never && (is_filled_in || call.does == Does::Unknown) {
            here.add_all_it_may_stage_or_unstage(&top, ran)?;
        }
        let its_tree_is_unknown = match call.does {
            Does::OnlyReads if !is_filled_in => refs_may_have_moved,
            Does::Acts(acts) if !is_filled_in || discards == Discards::Never => {
                for act in acts {
                    match act {
                        Act::Discards { files } => {
                            here.act_on();
                            here.discarded.extend(files);
                        }
                        Act::RemovesUntracked { files } => {
                            here.act_on();
                            here.untracked.extend(files);
                        }
                        Act::Stages { files, .. } | Act::Unstages { files } => {
                            here.staged_or_unstaged_first.extend(files);
                        }
                        _ => {}
                    }
                }
                refs_may_have_moved
            }
            _ if discards == Discards::Never => false,
            _ => {
                here.act_on();
                if is_one_of(ran, &["clean"]) {
                    here.add_all_a_clean_may_remove(&top, ran)?;
                } else {
                    let changed = uncommitted(&top, "--untracked-files=no")?;
                    here.discarded.extend(changed);
                }
                true
            }
        };
        if its_tree_is_unknown && discards != Discards::Never && may_write_another_tree(ran) {
            here.act_on();
            here.add_all_another_tree_may_overwrite(&top)?;
        }
        Ok(())
    }
}

impl LostHere {
    fn files_to_copy(&self) -> BTreeSet<PathBuf> {
        self.discarded.union(&self.untracked).cloned().collect()
    }

    fn act_on(&mut self) {
        self.is_acted_on = true;
        self.discarded.append(&mut self.staged_or_unstaged_first);
        self.may_lose_ignored |= self.may_stage_ignored_first;
    }

    fn add_all_it_may_stage_or_unstage(&mut self, top: &Path, ran: &Ran) -> anyhow::Result<()> {
        let stages = is_one_of(ran, &["add", "stage"]);
        let files = uncommitted(
            top,
            if stages {
                "--untracked-files=all"
            } else {
                "--untracked-files=no"
            },
        )?;
        self.staged_or_unstaged_first.extend(files);
        if stages && may_have(ran, |flags| flags.short('f') || flags.long("--fo")) {
            self.may_stage_ignored_first |= holds_ignored_files(top)?;
        }
        Ok(())
    }

    fn add_all_another_tree_may_overwrite(&mut self, top: &Path) -> anyhow::Result<()> {
        let files = uncommitted(top, "--untracked-files=all")?;
        self.may_be_overwritten.extend(files);
        let ignored = IGNORED_IT_MAY_OVERWRITE.to_owned();
        if !self.may_overwrite_uncopied.contains(&ignored) && holds_ignored_files(top)? {
            self.may_overwrite_uncopied.push(ignored);
        }
        Ok(())
    }

    fn copy_what_may_be_overwritten_within(&mut self, most: u64, top: &Path) -> anyhow::Result<()> {
        let overwritten = std::mem::take(&mut self.may_be_overwritten);
        if overwritten.is_empty() {
            return Ok(());
        }
        let mut every = overwritten.clone();
        every.extend(self.discarded.iter().chain(&self.untracked).cloned());
        if untracked_over(most, top, &every)?.is_none() {
            self.discarded.extend(overwritten);
        } else {
            self.may_overwrite_uncopied.push(format!(
                "{UNTRACKED_IT_MAY_OVERWRITE} {} MB",
                megabytes(most)
            ));
        }
        Ok(())
    }

    fn add_all_a_clean_may_remove(&mut self, top: &Path, ran: &Ran) -> anyhow::Result<()> {
        let shows_its_flags = may_have(ran, |flags| {
            flags.short('f') || flags.long("--f") || flags.short('i') || flags.long("--i")
        });
        let ignored = may_have(ran, |flags| flags.short('x') || flags.short('X'));
        let repositories = may_have(ran, |flags| {
            let long = flags.before_the_dashes();
            flags.times_short('f') + long.filter(|arg| arg.starts_with("--f")).count() > 1
        });
        let mut args = vec!["clean", "-d", "--force"];
        if repositories || !shows_its_flags {
            args.push("--force");
        }
        if ignored || !shows_its_flags {
            args.push("-x");
        }
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        let widest = Ran {
            program: String::from("git"),
            args_as_sh_splits_them: args.clone(),
            args,
            paths_named: Vec::new(),
            read_from: Vec::new(),
            code: None,
        };
        let call = what_git_would_do(&widest, top)?;
        let Some(Does::Acts(acts)) = call.map(|call| call.does) else {
            anyhow::bail!("git does not say what a clean of {} removes", top.display());
        };
        for act in acts {
            if let Act::RemovesUntracked { files } = act {
                self.untracked.extend(files);
            }
        }
        Ok(())
    }

    fn leave_out_ignored(&mut self, top: &Path) -> anyhow::Result<()> {
        if self.untracked.is_empty() {
            return Ok(());
        }
        let mut asked = Vec::new();
        for path in &self.untracked {
            asked.extend(HERE);
            asked.extend(path.as_os_str().as_bytes());
            asked.push(0);
        }
        let ignored = Git::new(top, &["check-ignore", "-z", "--stdin"])
            .told(&asked)?
            .bytes_or_none_at_exit_1()?
            .unwrap_or_default();
        let ignored: BTreeSet<PathBuf> = fields(&ignored)
            .map(|path| path_of(path.strip_prefix(HERE).unwrap_or(path)))
            .collect();
        self.untracked.retain(|path| !ignored.contains(path));
        let kept: BTreeSet<&Path> = self
            .untracked
            .iter()
            .flat_map(|path| path.ancestors())
            .collect();
        let named: BTreeSet<String> = ignored
            .iter()
            .map(|path| {
                let folders = path.ancestors().skip(1);
                let whole_folder = folders
                    .take_while(|folder| {
                        !folder.as_os_str().is_empty()
                            && !kept.contains(folder)
                            && !os::has_checkout(&top.join(folder))
                    })
                    .last();
                match whole_folder {
                    Some(folder) => format!("{}/ (ignored)", folder.display()),
                    None => format!("{} (ignored)", path.display()),
                }
            })
            .collect();
        self.ignored = named.into_iter().collect();
        Ok(())
    }

    fn larger_than(&self, most: u64, top: &Path) -> anyhow::Result<Option<Found>> {
        let files = self.untracked.union(&self.discarded).cloned().collect();
        let Some(mut sizes) = untracked_over(most, top, &files)? else {
            return Ok(None);
        };
        let whole = whole(&sizes);
        sizes.sort_by(|one, other| other.cmp(one));
        let largest: Vec<String> = sizes
            .iter()
            .take(LARGEST_NAMED)
            .map(|(size, path)| format!("{} ({} MB)", path.display(), megabytes(*size)))
            .collect();
        Ok(Some(Found {
            answer: Answer::Refuse,
            advice: Advice {
                reason: format!(
                    "The untracked files it may remove in {} hold {} MB, and wf copied none of them, since it copies at most {} MB before git removes them. The largest: {}.",
                    top.display(),
                    megabytes(whole),
                    megabytes(most),
                    largest.join(", ")
                ),
                instead: String::from(
                    "Move or delete the large ones by name if they are yours to remove, or give git only the paths you mean, then run it again.",
                ),
            },
        }))
    }
}

fn whole(sizes: &[(u64, &Path)]) -> u64 {
    sizes.iter().map(|(size, _)| size).sum()
}

fn untracked_over<'a>(
    most: u64,
    top: &Path,
    files: &'a BTreeSet<PathBuf>,
) -> anyhow::Result<Option<Vec<(u64, &'a Path)>>> {
    let mut sizes: Vec<(u64, &Path)> = files
        .iter()
        .filter_map(|path| {
            let metadata = top.join(path).symlink_metadata().ok()?;
            Some((metadata.len(), path.as_path()))
        })
        .collect();
    if whole(&sizes) <= most {
        return Ok(None);
    }
    let tracked = Git::new(top, &["ls-files", "-z"]).bytes()?;
    let tracked: BTreeSet<PathBuf> = fields(&tracked).map(path_of).collect();
    sizes.retain(|(_, path)| !tracked.contains(*path));
    Ok((whole(&sizes) > most).then_some(sizes))
}

fn holds_ignored_files(top: &Path) -> anyhow::Result<bool> {
    Ok(!ignored_files(top)?.is_empty())
}

fn ignored_files(top: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let ignored = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "-z",
    ];
    let answer = Git::new(top, &ignored).bytes()?;
    Ok(fields(&answer).map(path_of).collect())
}

fn uncommitted(top: &Path, untracked: &str) -> anyhow::Result<Vec<PathBuf>> {
    let status = [
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--ignore-submodules=all",
        untracked,
    ];
    let answer = Git::new(top, &status).bytes()?;
    Ok(fields(&answer)
        .filter_map(|entry| entry.split_at_checked(3))
        .map(|(_, path)| path_of(path))
        .collect())
}

fn in_commits(count: usize) -> String {
    format!("{count} commit{}", if count == 1 { "" } else { "s" })
}

fn some_of(names: &[&str]) -> String {
    let more = names.len().saturating_sub(NAMED_AT_MOST);
    let named = names[..names.len() - more].join(", ");
    if more > 0 {
        format!("{named} and {more} more")
    } else {
        named
    }
}

fn restores(id: &str, checkout: &str) -> anyhow::Result<String> {
    let factory = wf::executable()?.to_string_lossy().into_owned();
    let command = [&factory, "kept", "restore", id, "--checkout", checkout];
    Ok(lane::shell_join(&command.map(str::to_owned)))
}

fn megabytes(bytes: u64) -> u64 {
    bytes.div_ceil(BYTES_IN_A_MEGABYTE)
}

fn joined(told: Vec<Found>) -> Option<Found> {
    told.into_iter().reduce(|one, next| Found {
        answer: one.answer,
        advice: Advice {
            reason: format!("{} {}", one.advice.reason, one.advice.instead),
            instead: format!("{} {}", next.advice.reason, next.advice.instead),
        },
    })
}

struct Folders {
    visited: Vec<PathBuf>,
    may_be_in_any: bool,
    is_lost: bool,
}

impl Folders {
    fn from(folder: &Path, may_be_in_any: bool) -> Folders {
        Folders {
            visited: vec![folder.to_owned()],
            may_be_in_any,
            is_lost: false,
        }
    }

    fn git_may_run_in(&self) -> &[PathBuf] {
        if self.may_be_in_any {
            &self.visited
        } else {
            &self.visited[self.visited.len() - 1..]
        }
    }

    fn follow(&mut self, ran: &Ran) {
        let to = ran
            .args
            .iter()
            .find(|arg| *arg == "-" || !arg.starts_with('-'))
            .map_or("~", String::as_str);
        if ran.program == "popd" || to == "-" {
            self.may_be_in_any = true;
            return;
        }
        let home = std::env::home_dir();
        let from_home = ["~", "$HOME", "${HOME}"].iter().find_map(|name| {
            let rest = to.strip_prefix(name)?;
            (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/'))
        });
        let in_home = from_home.zip(home).map(|(rest, home)| home.join(rest));
        let reached: Vec<PathBuf> = self
            .git_may_run_in()
            .iter()
            .filter_map(|here| match &in_home {
                Some(folder) => Some(folder.clone()),
                None => in_the_checkout_around(here, to).or_else(|| Some(here.join(to))),
            })
            .filter(|folder| folder.is_dir())
            .filter_map(|folder| folder.canonicalize().ok())
            .collect();
        if reached.is_empty() {
            self.is_lost |= to != WHERE_THE_CHECKOUT_BEGINS && to.contains(FILLED_IN_BY_THE_SHELL);
            return;
        }
        let leaves_the_unknown = from_home.is_some() || Path::new(to).is_absolute();
        self.is_lost &= self.may_be_in_any || !leaves_the_unknown;
        self.visited.retain(|folder| !reached.contains(folder));
        for folder in reached {
            if !self.visited.contains(&folder) {
                self.visited.push(folder);
            }
        }
    }
}

#[cfg(test)]
mod tests;
