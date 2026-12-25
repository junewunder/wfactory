use std::path::{Path, PathBuf};

use serde_json::Value;
use wf::Hand;
use wf::first_look::{
    ChangedBefore, anything_was_changed_before, changed_before_each,
    was_changed_when_the_session_began,
};
use wf::guard::{Asked, WhatRan};
use wf::hook::{Ended, Moment};
use wf::report::shell::RanIn;

use super::entries::{Entry, Taken, entries, every_file_in, taken};
use super::{SERVES_BETTER, Unnamed, numbered, unnamed};
use crate::git_words::{named, subcommand};
use crate::switched_checkout::tree_of;

const SAYS_WHAT_IT_DROPPED: &str = "Dropped ";
const SAYS_WHAT_IT_SAVED: &str = "Saved working directory and index state ";
const BEGINS_A_NUMBER: &str = "stash@{";
const ENDS_THE_FLAGS: &str = "--";
const BEGINS_ITS_MESSAGE: char = 'm';
const FOUND_NOTHING_TO_SAVE: &str = "No local changes to save";
const QUIET: &str = "--quiet";
const FOUND_NOTHING_TO_TAKE: &str = "No stash entries found";
const SHORTEST_ID: usize = 40;
const LEAVES_THE_ENTRY: &str = "apply";
const HOW_TO_PUT_BACK: &str = "git prints the id of an entry it pops or drops: git stash store ID puts it back. After git stash clear, git fsck --unreachable still finds the entries. Changes it brought into this work tree have to be taken out by name.";

pub fn says_whose_entry_it_took(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let printed = printed(&asked.event().moment);
    let ran = asked.ran_in_folders();
    let used = |wanted: Unnamed| {
        ran.iter()
            .filter(move |found| unnamed(&found.ran) == Some(wanted))
            .collect::<Vec<&RanIn>>()
    };
    if !used(Unnamed::Clears).is_empty() {
        return Ok(Some(may_have(
            "`git stash clear` may have dropped entries that other work trees made.",
        )));
    }
    let takes = used(Unnamed::Takes);
    if !takes.is_empty()
        && let Some(told) = says_of_takes(&takes, &printed)?
    {
        return Ok(Some(told));
    }
    says_of_puts(asked, hand, &ran, &printed)
}

fn says_of_puts(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    ran: &[RanIn],
    printed: &str,
) -> anyhow::Result<Option<WhatRan>> {
    let event = asked.event();
    let puts: Vec<&RanIn> = ran
        .iter()
        .filter(|found| unnamed(&found.ran) == Some(Unnamed::Puts))
        .collect();
    if puts.is_empty() || !anything_was_changed_before(hand, event.app, &event.session)? {
        return Ok(None);
    }
    let made = made_and_kept(printed);
    let may_have_made_one_unsaid = made.is_empty()
        && !printed.contains(FOUND_NOTHING_TO_SAVE)
        && puts.iter().any(|found| says_nothing(found))
        && !ran.iter().any(brings_back_or_drops);
    let mut trees: Vec<PathBuf> = puts
        .iter()
        .filter_map(|found| tree_of(found)?.folder().canonicalize().ok())
        .collect();
    trees.sort();
    trees.dedup();
    let here = event.folder.canonicalize().ok();
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    for tree in trees {
        let entries = entries(&tree)?;
        let of_this_call = if may_have_made_one_unsaid {
            newest_of(&tree, &entries)
        } else {
            the_ones_made(&tree, &entries, &made)
        };
        for (at, entry) in of_this_call {
            let files = earlier_files_in(asked, hand, &tree, entry)?;
            if files.is_empty() {
                continue;
            }
            let files: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
            let did = if may_have_made_one_unsaid {
                "may have put away"
            } else {
                "put away"
            };
            happened.push(format!(
                "This `git stash` {did} files that were changed before this session began: {}. They are in {}.",
                named(&files),
                numbered(at)
            ));
            let mut words = vec![String::from("git")];
            if here.as_ref() != Some(&tree) {
                words.extend([String::from("-C"), tree.display().to_string()]);
            }
            words.extend(["stash", "pop"].map(str::to_owned));
            words.push(numbered(at));
            undo.push(format!("`{}`", wf::shell_join(&words)));
        }
    }
    Ok((!happened.is_empty()).then(|| WhatRan {
        happened: happened.join(" "),
        undo: format!(
            "{} brings back everything in the entry. Look at git stash list first, since the numbers move when an entry is made or dropped.",
            undo.join(" and ")
        ),
        next_time: format!("Name only your own files after git stash push --. {SERVES_BETTER}"),
    }))
}

fn earlier_files_in(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
    tree: &Path,
    entry: &Entry,
) -> anyhow::Result<Vec<PathBuf>> {
    let event = asked.event();
    let files = every_file_in(tree, entry)?;
    let whole: Vec<PathBuf> = files.iter().map(|file| tree.join(file)).collect();
    let was_changed = was_changed_when_the_session_began(hand, event.app, &event.session, &whole)?;
    let now = changed_before_each(hand, event.app, &event.session, &whole)?;
    Ok(files
        .into_iter()
        .zip(was_changed.into_iter().zip(now))
        .filter(|(_, (was_changed, now))| *was_changed && *now != ChangedBefore::AndUntouchedSince)
        .map(|(file, _)| file)
        .collect())
}

fn made_and_kept(printed: &str) -> Vec<&str> {
    let mut made: Vec<&str> = Vec::new();
    for line in printed.lines() {
        if let Some((_, says)) = line.split_once(SAYS_WHAT_IT_SAVED) {
            made.push(says.trim_end());
        } else if let Some(at) = number_dropped(line)
            && let Some(nth) = made.len().checked_sub(at + 1)
        {
            made.remove(nth);
        }
    }
    made.reverse();
    made
}

fn number_dropped(line: &str) -> Option<usize> {
    let (_, dropped) = line.split_once(SAYS_WHAT_IT_DROPPED)?;
    let (_, number) = dropped.split_once(BEGINS_A_NUMBER)?;
    number.split_once('}')?.0.parse().ok()
}

fn the_ones_made<'e>(
    tree: &Path,
    entries: &'e [Entry],
    newest_first: &[&str],
) -> Vec<(usize, &'e Entry)> {
    let mut looked_at = 0;
    newest_first
        .iter()
        .filter_map(|says| {
            let (at, entry) = entries
                .iter()
                .enumerate()
                .skip(looked_at)
                .find(|(_, entry)| entry.says.starts_with(says))?;
            looked_at = at + 1;
            Some((at, entry))
        })
        .filter(|(_, entry)| {
            entry
                .made_in
                .as_deref()
                .is_none_or(|made_in| made_in == tree)
        })
        .collect()
}

fn newest_of<'e>(tree: &Path, entries: &'e [Entry]) -> Vec<(usize, &'e Entry)> {
    entries
        .iter()
        .enumerate()
        .take(1)
        .filter(|(_, entry)| entry.made_in.as_deref() == Some(tree))
        .collect()
}

fn says_nothing(found: &RanIn) -> bool {
    let is_quiet = subcommand(&found.ran.args).is_some_and(|(_, words)| {
        words
            .iter()
            .take_while(|word| *word != ENDS_THE_FLAGS)
            .any(|word| {
                word == QUIET
                    || word
                        .strip_prefix('-')
                        .filter(|letters| !letters.starts_with('-'))
                        .and_then(|letters| letters.split(BEGINS_ITS_MESSAGE).next())
                        .is_some_and(|letters| letters.contains('q'))
            })
    });
    is_quiet || !found.redirected_into.is_empty()
}

fn brings_back_or_drops(found: &RanIn) -> bool {
    found.ran.program == "git"
        && subcommand(&found.ran.args)
            .filter(|(name, _)| *name == "stash")
            .and_then(|(_, words)| words.first())
            .is_some_and(|verb| ["pop", "drop", "branch", "apply"].contains(&verb.as_str()))
}

pub fn printed(moment: &Moment) -> String {
    match moment {
        Moment::AfterTool {
            ended: Ended::Answered(answer),
            ..
        } => {
            let mut texts = Vec::new();
            texts_in(answer, &mut texts);
            texts.join("\n")
        }
        Moment::AfterTool {
            ended: Ended::Failed(why),
            ..
        } => why.clone(),
        _ => String::new(),
    }
}

fn texts_in<'a>(answer: &'a Value, texts: &mut Vec<&'a str>) {
    match answer {
        Value::String(text) => texts.push(text),
        Value::Array(all) => all.iter().for_each(|one| texts_in(one, texts)),
        Value::Object(fields) => fields.values().for_each(|one| texts_in(one, texts)),
        _ => {}
    }
}

fn may_have(happened: &str) -> WhatRan {
    WhatRan {
        happened: happened.to_owned(),
        undo: String::from(HOW_TO_PUT_BACK),
        next_time: next_time(),
    }
}

fn next_time() -> String {
    format!("Name your own entry, as git stash list numbers it. {SERVES_BETTER}")
}

fn says_of_takes(takes: &[&RanIn], printed: &str) -> anyhow::Result<Option<WhatRan>> {
    let ids = dropped_ids(printed);
    let drops = takes
        .iter()
        .filter(|found| !leaves_the_entry(found))
        .count();
    if drops == takes.len() && ids.len() == drops {
        let mut not_its_own = Vec::new();
        for (found, id) in takes.iter().zip(&ids) {
            let Some(tree) = tree_of(found) else {
                return Ok(Some(unknown()));
            };
            if let Some(entry) = taken(tree.folder(), id)? {
                let here = tree.folder().canonicalize()?;
                if entry.made_in.as_deref() != Some(&here) {
                    not_its_own.push((*id, entry));
                }
            }
        }
        return Ok((!not_its_own.is_empty()).then(|| took(&not_its_own)));
    }
    if ids.is_empty() && printed.contains(FOUND_NOTHING_TO_TAKE) {
        return Ok(None);
    }
    Ok(Some(unknown()))
}

fn unknown() -> WhatRan {
    may_have("This may have taken a stash entry that another work tree made, since it named none.")
}

fn took(entries: &[(&str, Taken)]) -> WhatRan {
    let whose: Vec<String> = entries
        .iter()
        .map(|(id, entry)| match &entry.made_in {
            Some(tree) => format!(
                "{id}, {:?}, which was made in {}",
                entry.says,
                tree.display()
            ),
            None => format!(
                "{id}, {:?}, and wf cannot tell which work tree made it",
                entry.says
            ),
        })
        .collect();
    let stores: Vec<String> = entries
        .iter()
        .map(|(id, entry)| {
            wf::shell_join(&["git", "stash", "store", "-m", &entry.says, id].map(str::to_owned))
        })
        .collect();
    WhatRan {
        happened: format!(
            "This named no entry, so it took one off the stash list that all work trees share: {}.",
            whose.join("; ")
        ),
        undo: format!(
            "`{}` puts it back on the list. Changes it brought into this work tree have to be taken out by name.",
            stores.join(" && ")
        ),
        next_time: next_time(),
    }
}

fn leaves_the_entry(found: &RanIn) -> bool {
    subcommand(&found.ran.args)
        .and_then(|(_, words)| words.first())
        .is_some_and(|verb| verb == LEAVES_THE_ENTRY)
}

fn dropped_ids(printed: &str) -> Vec<&str> {
    printed
        .split(SAYS_WHAT_IT_DROPPED)
        .skip(1)
        .filter_map(|after| {
            let (_, id) = after.split_once(" (")?;
            let (id, _) = id.split_once(')')?;
            let is_an_id = id.len() >= SHORTEST_ID && id.bytes().all(|b| b.is_ascii_hexdigit());
            is_an_id.then_some(id)
        })
        .collect()
}
