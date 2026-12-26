mod after;
mod changes;
mod entries;
mod words;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry::{Occupied, Vacant};
use std::path::{Path, PathBuf};

use crate::git::what_git_would_do;
use jiff::Timestamp;
use wf::first_look::{
    ChangedBefore, anything_was_changed_before, changed_before_each, work_tree_holding,
};
use wf::guard::{Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern};
use wf::report::shell::git::{Act, Does, Stash};
use wf::report::shell::{Ran, RanIn, only_reads};
use wf::{Hand, shell_join};

pub(crate) use self::after::printed;
use self::after::says_whose_entry_it_took;
use self::changes::{BroughtBack, Changes, PutAway};
use self::entries::{Entry, On, entries, repository_of};
use self::words::Words;
use crate::git_words::{OFFERED_AT_MOST, line_naming, named, subcommand};

const LISTED_AT_MOST: usize = 10;
const CHANGES_NO_FILE: [&str; 41] = [
    "}",
    ":",
    "break",
    "case",
    "column",
    "comm",
    "continue",
    "date",
    "done",
    "esac",
    "exit",
    "false",
    "fi",
    "for",
    "hash",
    "hostname",
    "less",
    "md5sum",
    "popd",
    "printenv",
    "printf",
    "pushd",
    "read",
    "return",
    "rev",
    "select",
    "seq",
    "set",
    "sha256sum",
    "shopt",
    "tac",
    "trap",
    "tree",
    "true",
    "type",
    "ulimit",
    "umask",
    "uname",
    "unset",
    "wait",
    "whoami",
];
const GIT_LEAVES_THE_FILES: [&str; 16] = [
    "branch",
    "bundle",
    "config",
    "fetch",
    "gc",
    "maintenance",
    "notes",
    "pack-refs",
    "prune",
    "push",
    "reflog",
    "remote",
    "repack",
    "tag",
    "update-ref",
    "worktree",
];
const HOME: &str = "~/";
const FILLED_IN_BY_THE_SHELL: [char; 5] = ['$', '`', '*', '?', '{'];
const DEVICES: &str = "/dev/";
const SERVES_BETTER: &str = "All work trees of a repository share one stash list, so a commit on your own branch usually keeps work better, and `git worktree add --detach PATH HEAD` gives a second work tree at the base to compare with.";
const SECONDS_IN_A_MINUTE: i64 = 60;
const SECONDS_IN_AN_HOUR: i64 = 60 * SECONDS_IN_A_MINUTE;
const SECONDS_IN_A_DAY: i64 = 24 * SECONDS_IN_AN_HOUR;

pub fn guard() -> Guard {
    Guard {
        name: String::from("shared-stash"),
        stops: Pattern::Where(uses_the_stash_unnamed),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This may take or drop a stash entry that another work tree made.",
            ),
            instead: String::from("Name your own entry, as git stash list numbers it."),
        },
        examples: Examples {
            stopped: [
                "git stash",
                "git stash -u",
                "git stash push -m wip",
                "git stash pop",
                "git stash pop --index",
                "git stash apply -q",
                "git stash drop",
                "git stash branch fix",
                "git stash clear",
                "git -C ../b stash pop",
                "cd a && git stash && cargo test; git stash pop",
                "bash -c 'git stash pop'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git stash list",
                "git stash show",
                "git stash show -p stash@{1}",
                "git stash pop stash@{1}",
                "git stash pop --index 1",
                "git stash apply stash@{0}",
                "git stash drop stash@{1}",
                "git stash branch fix stash@{1}",
                "git status",
                "git commit -m 'git stash pop'",
                "echo git stash pop",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks_at_the_entries),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_whose_entry_it_took)),
        at_git: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unnamed {
    Puts,
    Takes,
    Clears,
}

pub(crate) fn puts_away(ran: &Ran) -> bool {
    unnamed(ran) == Some(Unnamed::Puts)
}

fn unnamed(ran: &Ran) -> Option<Unnamed> {
    if ran.program != "git" {
        return None;
    }
    let (_, words) = subcommand(&ran.args).filter(|(name, _)| *name == "stash")?;
    let Some((verb, rest)) = words.split_first() else {
        return Some(Unnamed::Puts);
    };
    let operands = rest.iter().filter(|word| !word.starts_with('-')).count();
    match verb.as_str() {
        "push" | "save" => Some(Unnamed::Puts),
        "clear" => Some(Unnamed::Clears),
        "pop" | "apply" | "drop" if operands == 0 => Some(Unnamed::Takes),
        "branch" if operands == 1 => Some(Unnamed::Takes),
        flag if flag.starts_with('-') => Some(Unnamed::Puts),
        _ => None,
    }
}

fn uses_the_stash_unnamed(asked: &Asked<'_>) -> bool {
    asked.ran().iter().any(|ran| unnamed(ran).is_some())
}

#[derive(Debug, Clone, Copy)]
enum Slot {
    MadeInThisCall(usize),
    Made(usize),
}

enum Take {
    Copy { restores_the_index: bool },
    Out { restores_the_index: bool },
    Away,
}

struct Repository {
    entries: Vec<Entry>,
    slots: Vec<Slot>,
}

struct Put {
    tree: PathBuf,
    away: PutAway,
    takes_untracked: bool,
    comes_back: bool,
}

struct Followed {
    now: Timestamp,
    session_folder: Option<PathBuf>,
    repositories: BTreeMap<PathBuf, Repository>,
    trees: BTreeMap<PathBuf, Changes>,
    puts: Vec<Put>,
    may_have_written_anywhere: bool,
    had_nothing_to_put_away: bool,
}

fn looks_at_the_entries(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let mut followed = Followed {
        now: hand.now(),
        session_folder: asked.event().folder.canonicalize().ok(),
        repositories: BTreeMap::new(),
        trees: BTreeMap::new(),
        puts: Vec::new(),
        may_have_written_anywhere: false,
        had_nothing_to_put_away: false,
    };
    for found in asked.ran_in_folders() {
        followed.redirects(&found)?;
        let ran = &found.ran;
        if ran.program != "git" {
            if !changes_no_file(ran) {
                followed.may_have_written();
            }
            continue;
        }
        let Some(folder) = found.folder else {
            continue;
        };
        if let Some(advice) = followed.runs(ran, &folder)? {
            return Ok(Some(Found {
                answer: Answer::Refuse,
                advice,
            }));
        }
    }
    followed.warns_of_earlier_changes(asked, hand)
}

fn changes_no_file(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    CHANGES_NO_FILE.contains(&ran.program.as_str()) || only_reads(&ran.program, &args)
}

fn file_named(target: &Path, folder: Option<&Path>) -> Option<PathBuf> {
    let name = folder
        .and_then(|at| target.strip_prefix(at).ok())
        .unwrap_or(target);
    if name.to_string_lossy().contains(FILLED_IN_BY_THE_SHELL) {
        return None;
    }
    if let Ok(below) = name.strip_prefix(HOME) {
        return Some(std::env::home_dir()?.join(below));
    }
    target.is_absolute().then(|| target.to_owned())
}

impl Followed {
    fn redirects(&mut self, found: &RanIn) -> anyhow::Result<()> {
        let folder = found.folder.as_deref();
        let opened = found
            .opened_for_writing
            .iter()
            .map(|output| output.file.as_path());
        let without_folder = found
            .redirected_into
            .iter()
            .filter(|_| folder.is_none())
            .map(Path::new);
        for target in opened.chain(without_folder) {
            if target.starts_with(DEVICES) {
                continue;
            }
            match file_named(target, folder) {
                None => self.may_have_written(),
                Some(file) => {
                    if let Some((tree, file)) = work_tree_holding(&file) {
                        self.changes_in(tree.folder())?.is_written(file)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn may_have_written(&mut self) {
        self.may_have_written_anywhere = true;
        for changes in self.trees.values_mut() {
            changes.may_be_anywhere();
        }
    }

    fn changes_in(&mut self, tree: &Path) -> anyhow::Result<&mut Changes> {
        Ok(match self.trees.entry(tree.canonicalize()?) {
            Occupied(followed) => followed.into_mut(),
            Vacant(new) => {
                let mut changes = Changes::of(tree)?;
                if self.may_have_written_anywhere {
                    changes.may_be_anywhere();
                }
                new.insert(changes)
            }
        })
    }

    fn runs(&mut self, ran: &Ran, folder: &Path) -> anyhow::Result<Option<Advice>> {
        let Some(call) = what_git_would_do(ran, folder)? else {
            return Ok(None);
        };
        let Some(tree) = call.checkout.and_then(|checkout| checkout.work_tree) else {
            return Ok(None);
        };
        let Some(words) = Words::of(ran, folder, &tree) else {
            return Ok(None);
        };
        let acts = match call.does {
            Does::OnlyReads => return Ok(None),
            Does::Acts(acts) => acts,
            _ => {
                if unnamed(ran) == Some(Unnamed::Puts) {
                    self.puts_away(&words, &tree, None)?;
                } else if !GIT_LEAVES_THE_FILES.contains(&words.name) {
                    self.changes_in(&tree)?.may_be_anywhere();
                }
                return Ok(None);
            }
        };
        self.changes_in(&tree)?.follows(&acts, &words);
        for act in acts {
            let Act::Stashes(stash) = act else {
                continue;
            };
            let refused = match stash {
                Stash::Puts { files, .. } => {
                    self.puts_away(&words, &tree, Some(&files))?;
                    None
                }
                Stash::Applies {
                    entry,
                    restores_the_index,
                } => self.takes(
                    ran,
                    &tree,
                    entry.as_deref(),
                    &Take::Copy { restores_the_index },
                )?,
                Stash::Pops {
                    entry,
                    restores_the_index,
                } => self.takes(
                    ran,
                    &tree,
                    entry.as_deref(),
                    &Take::Out { restores_the_index },
                )?,
                Stash::Drops { entry } => self.takes(ran, &tree, entry.as_deref(), &Take::Away)?,
                Stash::Clears => self.clears(&tree)?,
                _ => None,
            };
            if refused.is_some() {
                return Ok(refused);
            }
        }
        Ok(None)
    }

    fn repository(&mut self, tree: &Path) -> anyhow::Result<&mut Repository> {
        let place = repository_of(tree)?;
        if !self.repositories.contains_key(&place) {
            let entries = entries(tree)?;
            let slots = (0..entries.len()).map(Slot::Made).collect();
            self.repositories
                .insert(place.clone(), Repository { entries, slots });
        }
        self.repositories
            .get_mut(&place)
            .ok_or_else(|| anyhow::anyhow!("the stash of {} was not kept", place.display()))
    }

    fn puts_away(
        &mut self,
        words: &Words<'_>,
        tree: &Path,
        files: Option<&[PathBuf]>,
    ) -> anyhow::Result<()> {
        let away = self.changes_in(tree)?.puts_away(files, words);
        self.had_nothing_to_put_away = away.is_none();
        let Some(away) = away else {
            return Ok(());
        };
        let nth = self.puts.len();
        self.repository(tree)?
            .slots
            .insert(0, Slot::MadeInThisCall(nth));
        self.puts.push(Put {
            tree: tree.to_path_buf(),
            away,
            takes_untracked: words.takes_untracked(),
            comes_back: false,
        });
        Ok(())
    }

    fn takes(
        &mut self,
        ran: &Ran,
        tree: &Path,
        entry: Option<&str>,
        take: &Take,
    ) -> anyhow::Result<Option<Advice>> {
        let (now, had_nothing) = (self.now, self.had_nothing_to_put_away);
        let here = tree.canonicalize()?;
        let repository = self.repository(tree)?;
        let at = match entry {
            None => 0,
            Some(entry) => match number_of(entry) {
                Some(at) => at,
                None => return Ok(None),
            },
        };
        let Some(slot) = repository.slots.get(at).copied() else {
            return Ok(None);
        };
        if entry.is_none() && !repository.is_of(slot, &here) {
            return Ok(Some(repository.names_the_right_one(
                ran,
                &here,
                now,
                had_nothing,
            )));
        }
        if !matches!(take, Take::Copy { .. }) {
            repository.slots.remove(at);
        }
        let (Take::Copy { restores_the_index } | Take::Out { restores_the_index }) = take else {
            return Ok(None);
        };
        self.changes_in(tree)?;
        let Some(changes) = self.trees.get_mut(&here) else {
            return Ok(None);
        };
        let back = match slot {
            Slot::MadeInThisCall(nth) => {
                self.puts[nth].comes_back = true;
                BroughtBack::MadeInThisCall(&self.puts[nth].away)
            }
            Slot::Made(_) => BroughtBack::MadeBefore,
        };
        changes.gets_back(&back, *restores_the_index);
        Ok(None)
    }

    fn clears(&mut self, tree: &Path) -> anyhow::Result<Option<Advice>> {
        let now = self.now;
        let here = tree.canonicalize()?;
        let elsewhere = (self.session_folder.as_ref() != Some(&here)).then_some(tree);
        let repository = self.repository(tree)?;
        let (own, others): (Vec<usize>, Vec<usize>) =
            (0..repository.slots.len()).partition(|at| repository.is_own(*at, &here));
        if others.is_empty() {
            repository.slots.clear();
            return Ok(None);
        }
        let instead = if own.is_empty() {
            String::from(
                "None of them is known to be this work tree's, so there is nothing of its own to drop.",
            )
        } else {
            let drops: Vec<String> = own
                .iter()
                .rev()
                .map(|at| {
                    let mut words = vec![String::from("git")];
                    if let Some(tree) = elsewhere {
                        words.extend([String::from("-C"), tree.display().to_string()]);
                    }
                    words.extend(["stash", "drop"].map(str::to_owned));
                    words.push(numbered(*at));
                    shell_join(&words)
                })
                .collect();
            format!(
                "To drop only this work tree's own, run: {}",
                drops.join(" && ")
            )
        };
        Ok(Some(Advice {
            reason: format!(
                "`git stash clear` would drop entries that this work tree is not known to have made:\n{}\n",
                repository.listed(&here, now)
            ),
            instead: format!("{instead}\n{SERVES_BETTER}"),
        }))
    }

    fn warns_of_earlier_changes(
        &self,
        asked: &Asked<'_>,
        hand: &Hand<'_, ()>,
    ) -> anyhow::Result<Option<Found>> {
        let event = asked.event();
        let stay_away: Vec<&Put> = self.puts.iter().filter(|put| !put.comes_back).collect();
        if stay_away.is_empty() || !anything_was_changed_before(hand, event.app, &event.session)? {
            return Ok(None);
        }
        for put in stay_away {
            let whole: Vec<PathBuf> = put
                .away
                .files
                .iter()
                .map(|file| put.tree.join(file))
                .collect();
            let told = changed_before_each(hand, event.app, &event.session, &whole)?;
            let those = |wanted: &[ChangedBefore]| -> Vec<&Path> {
                put.away
                    .files
                    .iter()
                    .zip(&told)
                    .filter(|(_, told)| wanted.contains(told))
                    .map(|(file, _)| file.as_path())
                    .collect()
            };
            let earlier = those(&[ChangedBefore::AndUntouchedSince, ChangedBefore::AndSince]);
            if !earlier.is_empty() {
                let is_here = self.session_folder == put.tree.canonicalize().ok();
                return Ok(Some(Found {
                    answer: Answer::Warn,
                    advice: Advice {
                        reason: format!(
                            "This `git stash` puts away files that were changed before this session began: {}.",
                            named(&earlier)
                        ),
                        instead: format!(
                            "{} {SERVES_BETTER}",
                            put.how_to_take_only(&those(&[ChangedBefore::No]), is_here)
                        ),
                    },
                }));
            }
        }
        Ok(None)
    }
}

impl Put {
    fn how_to_take_only(&self, own: &[&Path], is_here: bool) -> String {
        if own.is_empty() {
            return String::from(
                "Nothing else it takes is known to be only this session's work, so leave those files where they are.",
            );
        }
        let does: &[&str] = if self.takes_untracked {
            &["stash", "push", "--include-untracked"]
        } else {
            &["stash", "push"]
        };
        let elsewhere = (!is_here).then_some(self.tree.as_path());
        let line = line_naming(elsewhere, does, &own[..own.len().min(OFFERED_AT_MOST)]);
        if own.len() > OFFERED_AT_MOST {
            format!(
                "Name only your own {} files, starting with: `{line}`.",
                own.len()
            )
        } else {
            format!("Put away only your own: `{line}`.")
        }
    }
}

impl Repository {
    fn is_of(&self, slot: Slot, here: &Path) -> bool {
        match slot {
            Slot::MadeInThisCall(_) => true,
            Slot::Made(nth) => self.entries[nth].made_in.as_deref() == Some(here),
        }
    }

    fn is_own(&self, at: usize, here: &Path) -> bool {
        self.slots
            .get(at)
            .is_some_and(|slot| self.is_of(*slot, here))
    }

    fn listed(&self, here: &Path, now: Timestamp) -> String {
        let mut lines: Vec<String> = self
            .slots
            .iter()
            .take(LISTED_AT_MOST)
            .enumerate()
            .map(|(at, slot)| {
                let number = numbered(at);
                let Slot::Made(nth) = slot else {
                    return format!("- {number}: made by this call");
                };
                let entry = &self.entries[*nth];
                let on = match &entry.on {
                    On::Branch(branch) => format!("on {branch}"),
                    On::NoBranch => String::from("on no branch"),
                    On::NotSaid => String::from("on a branch it does not say"),
                };
                let made_in = match &entry.made_in {
                    Some(tree) if tree == here => String::from("made in this work tree"),
                    Some(tree) => format!("made in {}", tree.display()),
                    None => String::from("made in a work tree wf cannot tell"),
                };
                let age = age(now.as_second() - entry.at);
                format!("- {number}: {on}, {age} old, {made_in}")
            })
            .collect();
        if self.slots.len() > LISTED_AT_MOST {
            lines.push(format!(
                "- and {} more in `git stash list`",
                self.slots.len() - LISTED_AT_MOST
            ));
        }
        lines.join("\n")
    }

    fn names_the_right_one(
        &self,
        ran: &Ran,
        here: &Path,
        now: Timestamp,
        had_nothing_to_put_away: bool,
    ) -> Advice {
        let as_written = shell_join(&[&[String::from("git")], &ran.args[..]].concat());
        let top = match self.slots.first() {
            Some(Slot::Made(nth)) => self.entries[*nth].made_in.as_deref(),
            _ => None,
        };
        let whose = match top {
            Some(_) => "another work tree made that one",
            None => "wf cannot tell that this work tree made that one",
        };
        let nothing = if had_nothing_to_put_away {
            " As far as wf can tell, the `git stash` before it has nothing to put away, so it makes no entry."
        } else {
            ""
        };
        let own = (0..self.slots.len()).find(|at| self.is_own(*at, here));
        let mut instead = match own {
            Some(at) => {
                let words = [&[String::from("git")], &ran.args[..], &[numbered(at)]].concat();
                format!(
                    "For this work tree's own newest entry, run in its place: {}",
                    shell_join(&words)
                )
            }
            None => String::from(
                "No entry is known to be this work tree's, so it may have none to take.",
            ),
        };
        if top.is_none() {
            let shows = ["git", "stash", "show", "-p"].map(str::to_owned);
            instead.push_str(&format!(
                "\nIf {} may be yours, look with `{}`, and name it once you know.",
                numbered(0),
                shell_join(&[&shows[..], &[numbered(0)]].concat())
            ));
        }
        Advice {
            reason: format!(
                "`{as_written}` names no entry, so it takes the newest, and {whose}.{nothing} The entries:\n{}\n",
                self.listed(here, now)
            ),
            instead: format!("{instead}\n{SERVES_BETTER}"),
        }
    }
}

fn numbered(at: usize) -> String {
    format!("stash@{{{at}}}")
}

fn number_of(entry: &str) -> Option<usize> {
    let (_, number) = entry.strip_suffix('}')?.split_once("stash@{")?;
    number.parse().ok()
}

fn age(seconds: i64) -> String {
    match seconds.max(0) {
        s if s >= 2 * SECONDS_IN_A_DAY => format!("{} days", s / SECONDS_IN_A_DAY),
        s if s >= 2 * SECONDS_IN_AN_HOUR => format!("{} hours", s / SECONDS_IN_AN_HOUR),
        s if s >= 2 * SECONDS_IN_A_MINUTE => format!("{} minutes", s / SECONDS_IN_A_MINUTE),
        s => format!("{s} seconds"),
    }
}
