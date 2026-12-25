mod entries;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::{ChangedBefore, anything_was_changed_before, changed_before_each};
use wf::guard::{Advice, Answer, Asked, Example, Examples, Found, Guard, Pattern};
use wf::report::shell::Ran;
use wf::report::shell::git::{Act, Does, Stash, what_git_would_do};
use wf::{Hand, shell_join};

use self::entries::{Entry, On, entries, repository_of};
use crate::git_words::{OFFERED_AT_MOST, line_naming, named, subcommand};

const LISTED_AT_MOST: usize = 10;
const MOVES_THE_SHELL: [&str; 3] = ["cd", "pushd", "popd"];
const ENDS_THE_FLAGS: &str = "--";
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
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unnamed {
    Puts,
    Takes,
    Clears,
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

struct Repository {
    entries: Vec<Entry>,
    slots: Vec<Slot>,
}

struct Put {
    tree: PathBuf,
    files: Vec<PathBuf>,
    takes_untracked: bool,
    comes_back: bool,
}

struct Followed {
    now: Timestamp,
    session_folder: Option<PathBuf>,
    repositories: BTreeMap<PathBuf, Repository>,
    puts: Vec<Put>,
    may_have_written: bool,
    had_nothing_to_put_away: bool,
}

fn looks_at_the_entries(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let mut followed = Followed {
        now: hand.now(),
        session_folder: asked.event().folder.canonicalize().ok(),
        repositories: BTreeMap::new(),
        puts: Vec::new(),
        may_have_written: false,
        had_nothing_to_put_away: false,
    };
    for found in asked.ran_in_folders() {
        let ran = &found.ran;
        if ran.program != "git" {
            followed.may_have_written |= !MOVES_THE_SHELL.contains(&ran.program.as_str());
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

impl Followed {
    fn runs(&mut self, ran: &Ran, folder: &Path) -> anyhow::Result<Option<Advice>> {
        let Some(call) = what_git_would_do(ran, folder)? else {
            return Ok(None);
        };
        let Some(tree) = call.checkout.and_then(|checkout| checkout.work_tree) else {
            return Ok(None);
        };
        let acts = match call.does {
            Does::OnlyReads => return Ok(None),
            Does::Acts(acts) => acts,
            _ => {
                self.may_have_written = true;
                if unnamed(ran) == Some(Unnamed::Puts) {
                    self.puts_away(ran, tree, Vec::new())?;
                }
                return Ok(None);
            }
        };
        for act in acts {
            let Act::Stashes(stash) = act else {
                self.may_have_written = true;
                continue;
            };
            let refused = match stash {
                Stash::Puts { files, .. } => {
                    self.puts_away(ran, tree.clone(), files)?;
                    None
                }
                Stash::Applies { entry, .. } => self.takes(ran, &tree, entry.as_deref(), false)?,
                Stash::Pops { entry, .. } | Stash::Drops { entry } => {
                    self.takes(ran, &tree, entry.as_deref(), true)?
                }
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

    fn puts_away(&mut self, ran: &Ran, tree: PathBuf, files: Vec<PathBuf>) -> anyhow::Result<()> {
        if files.is_empty() && !self.may_have_written {
            self.had_nothing_to_put_away = true;
            return Ok(());
        }
        let nth = self.puts.len();
        let repository = self.repository(&tree)?;
        repository.slots.insert(0, Slot::MadeInThisCall(nth));
        self.puts.push(Put {
            tree,
            files,
            takes_untracked: takes_untracked(ran),
            comes_back: false,
        });
        Ok(())
    }

    fn takes(
        &mut self,
        ran: &Ran,
        tree: &Path,
        entry: Option<&str>,
        removes: bool,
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
        if removes {
            repository.slots.remove(at);
        }
        if let Slot::MadeInThisCall(nth) = slot
            && subcommand(&ran.args)
                .and_then(|(_, words)| words.first())
                .is_none_or(|verb| verb != "drop")
        {
            self.puts[nth].comes_back = true;
        }
        self.may_have_written = true;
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
            let whole: Vec<PathBuf> = put.files.iter().map(|file| put.tree.join(file)).collect();
            let told = changed_before_each(hand, event.app, &event.session, &whole)?;
            let those = |wanted: &[ChangedBefore]| -> Vec<&Path> {
                put.files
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
            " The `git stash` before it has nothing to put away, so it makes no entry."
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

fn takes_untracked(ran: &Ran) -> bool {
    ran.args
        .iter()
        .take_while(|word| *word != ENDS_THE_FLAGS)
        .any(|word| match word.strip_prefix("--") {
            Some(long) => long == "include-untracked" || long == "all",
            None => word
                .strip_prefix('-')
                .is_some_and(|letters| letters.starts_with(['u', 'a']) || letters.ends_with('u')),
        })
}

fn age(seconds: i64) -> String {
    match seconds.max(0) {
        s if s >= 2 * SECONDS_IN_A_DAY => format!("{} days", s / SECONDS_IN_A_DAY),
        s if s >= 2 * SECONDS_IN_AN_HOUR => format!("{} hours", s / SECONDS_IN_AN_HOUR),
        s if s >= 2 * SECONDS_IN_A_MINUTE => format!("{} minutes", s / SECONDS_IN_A_MINUTE),
        s => format!("{s} seconds"),
    }
}
