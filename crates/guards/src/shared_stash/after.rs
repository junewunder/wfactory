use wf::Hand;
use wf::first_look::anything_was_changed_before;
use wf::guard::{Asked, WhatRan};
use wf::hook::{Ended, Moment};
use wf::report::shell::RanIn;

use super::entries::{Taken, taken};
use super::{SERVES_BETTER, Unnamed, unnamed};
use crate::git_words::subcommand;
use crate::switched_checkout::tree_of;

const SAYS_WHAT_IT_DROPPED: &str = "Dropped ";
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
    if !takes.is_empty() {
        return says_of_takes(&takes, &printed);
    }
    let event = asked.event();
    if !used(Unnamed::Puts).is_empty()
        && anything_was_changed_before(hand, event.app, &event.session)?
    {
        return Ok(Some(WhatRan {
            happened: String::from(
                "This `git stash` may have put away files that were changed before this session began.",
            ),
            undo: String::from(
                "Find its entry with git stash list and git stash show --name-only, and bring the files back with git stash pop and the entry's own number.",
            ),
            next_time: format!("Name only your own files after git stash push --. {SERVES_BETTER}"),
        }));
    }
    Ok(None)
}

fn printed(moment: &Moment) -> String {
    match moment {
        Moment::AfterTool {
            ended: Ended::Answered(answer),
            ..
        } => answer.to_string(),
        Moment::AfterTool {
            ended: Ended::Failed(why),
            ..
        } => why.clone(),
        _ => String::new(),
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
