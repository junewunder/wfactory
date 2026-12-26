mod goes_to;
mod known;
mod public_already;
mod typed;

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use lane::Gh;
use secrets::Secrets;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Followed, Found, Guard, Pattern, ToLog,
    WhatRan,
};
use wf::report::shell::RanIn;

use self::goes_to::GoesTo;
use self::known::{Known, Machine, What};
use self::public_already::but_for_what_is_public;
use self::typed::{texts_written, without_commands};
use crate::sent_out::{
    Call, Moment, Place, Text, each_text_sent_out, may_send_out, within_the_time,
};

pub const NAME: &str = "private-words";
const NAMED_AT_MOST: usize = 5;
const TIME_TO_LEARN_IF_PRIVATE: Duration = Duration::from_millis(1500);
const WRITE_IT_WITHOUT: &str =
    "Write ~ for the home folder and a made-up name for a machine, an account or a person.";
const LOOK_FIRST: &str = "Read git diff --cached before a commit, and the text and the branch name before you send them.";

pub fn guard() -> Guard {
    Guard {
        name: NAME.to_owned(),
        stops: Pattern::Where(|asked| {
            asked
                .ran()
                .iter()
                .any(|ran| may_send_out(&ran.program, &ran.args))
        }),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This would send out a word the person keeps private, or a name of this machine.",
            ),
            instead: String::from(WRITE_IT_WITHOUT),
        },
        examples: Examples {
            stopped: [
                "git commit -m 'Fix the login'",
                "git push -u origin topic",
                "bash -c 'git push'",
                "gh pr create --title a --body b",
                "gh -R owner/name issue comment 5 --body-file notes.md",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git switch -c topic",
                "git config --get user.name",
                "echo git push",
                "gh pr view 5",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(looks),
        follows_commands: Some(learns_what_is_private),
        after_the_call: Some(AfterTheCall::Looks(looks_after)),
    }
}

fn looks(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    let gh = hand.gh().clone();
    let folder = asked.event().folder.clone();
    let looked = within_the_time(asked, move |call| {
        looked(call, &Known::in_folder(&folder, &Machine::this_one()), &gh)
    });
    Ok(looked.unwrap_or_else(|error| Some(not_looked_through(&format!("{error:#}")))))
}

fn looks_after(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<WhatRan>> {
    let gh = hand.gh().clone();
    let folder = asked.event().folder.clone();
    let looked = within_the_time(asked, move |call| {
        looked_after(call, &Known::in_folder(&folder, &Machine::this_one()), &gh)
    });
    Ok(looked.unwrap_or_else(|error| Some(went_unlooked(&format!("{error:#}")))))
}

fn learns_what_is_private(
    followed: &Followed<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Vec<ToLog>> {
    let began = os::call_began();
    let mut asked = BTreeSet::new();
    for found in followed.ran_in_folders() {
        let Some(folder) = &found.folder else {
            continue;
        };
        if !["git", "gh"].contains(&found.ran.program.as_str()) || !folder.is_dir() {
            continue;
        }
        let repositories = if may_send_out(&found.ran.program, &found.ran.args) {
            GoesTo::of(&found, folder)?.repositories
        } else {
            lane::github_repositories(folder, None)
        };
        for repository in repositories.into_iter().flatten() {
            if asked.insert(repository.clone()) {
                let left = TIME_TO_LEARN_IF_PRIVATE.saturating_sub(began.elapsed());
                hand.gh().is_private(folder, &repository, left);
            }
        }
    }
    Ok(Vec::new())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    what: What,
    word: String,
    place: Place,
    line: Option<usize>,
    whole_line: String,
    path_up_to_it: Option<PathBuf>,
}

impl Told {
    fn in_words(&self) -> String {
        let Told {
            what, word, place, ..
        } = self;
        let place = match (&self.path_up_to_it, self.line) {
            (Some(_), _) => format!("the path {place}"),
            (None, Some(line)) => format!("{place}, line {line}"),
            (None, None) => place.to_string(),
        };
        format!("{what} \"{word}\" in {place}")
    }
}

struct Going<'c> {
    by: &'c RanIn,
    to: GoesTo,
    known: Known,
    told: Vec<Told>,
}

struct Read<'c> {
    going: Vec<Going<'c>>,
    not_read: Vec<String>,
}

fn read<'c>(call: &'c Call, known: &Known) -> anyhow::Result<Read<'c>> {
    let mut going: Vec<Going<'c>> = Vec::new();
    let mut failed = None;
    let not_read = each_text_sent_out(call, &mut |by, text| {
        if told_in(&text, known, call).is_empty() {
            return;
        }
        let at = match going.iter().position(|going| std::ptr::eq(going.by, by)) {
            Some(at) => at,
            None => {
                let folder = by.folder.clone().unwrap_or_default();
                let to = match GoesTo::of(by, &folder) {
                    Ok(to) => to,
                    Err(error) => {
                        failed.get_or_insert(error);
                        GoesTo::somewhere(folder)
                    }
                };
                going.push(Going {
                    by,
                    known: known.sparing(&to.repositories),
                    to,
                    told: Vec::new(),
                });
                going.len() - 1
            }
        };
        let to_there = &mut going[at];
        for told in told_in(&text, &to_there.known, call) {
            if !to_there.told.contains(&told) {
                to_there.told.push(told);
            }
        }
    });
    let mut not_read = not_read.unwrap_or_else(|error| vec![format!("{error:#}")]);
    not_read.extend(failed.map(|error| format!("{error:#}")));
    Ok(Read { going, not_read })
}

fn told_in(text: &Text, known: &Known, call: &Call) -> Vec<Told> {
    let mut told = Vec::new();
    match &text.place {
        Place::TheCall | Place::ItsScripts => {
            for written in texts_written(call) {
                for (what, at) in known.found_in(&written) {
                    let line = line_around(&written, &at);
                    let nth = text
                        .text
                        .lines()
                        .position(|typed| typed.contains(line.trim()));
                    if let Some(nth) = nth {
                        told.push(told_at(text, what, &written, &at, nth));
                    }
                }
            }
        }
        Place::Flag(_) | Place::MessageOfACommit(None) | Place::Input => {
            let typed = without_commands(&text.text);
            for (what, at) in known.found_in(&typed) {
                told.push(told_at(text, what, &typed, &at, lines_before(&typed, &at)));
            }
        }
        _ => {
            for (what, at) in known.found_in(&text.text) {
                let nth = lines_before(&text.text, &at);
                told.push(told_at(text, what, &text.text, &at, nth));
            }
        }
    }
    if let Place::File { path, .. } = &text.place {
        let named = path.to_string_lossy();
        for (what, at) in known.found_in(&named) {
            let ends = named[at.end..]
                .find('/')
                .map_or(named.len(), |to| at.end + to);
            told.push(Told {
                path_up_to_it: Some(PathBuf::from(&named[..ends])),
                line: None,
                ..told_at(text, what, &named, &at, 0)
            });
        }
    }
    told
}

fn told_at(text: &Text, what: What, held_in: &str, at: &Range<usize>, nth: usize) -> Told {
    Told {
        what,
        word: held_in[at.clone()].to_owned(),
        place: text.place.clone(),
        line: (!matches!(text.place, Place::BranchName | Place::TagName))
            .then_some(text.first_line + nth),
        whole_line: line_around(held_in, at).to_owned(),
        path_up_to_it: None,
    }
}

fn line_around<'t>(text: &'t str, at: &Range<usize>) -> &'t str {
    let from = text[..at.start].rfind('\n').map_or(0, |end| end + 1);
    let to = text[at.end..]
        .find('\n')
        .map_or(text.len(), |end| at.end + end);
    &text[from..to]
}

fn lines_before(text: &str, at: &Range<usize>) -> usize {
    text[..at.start].matches('\n').count()
}

fn is_left_alone(to: &GoesTo, call: &Call, known: &Known, gh: &Gh) -> bool {
    if known.holds_in_private_too || to.repositories.is_empty() {
        return false;
    }
    to.repositories.iter().all(|repository| {
        let left = call.stops_by.map_or(gh.limit, |stops_by| {
            stops_by.saturating_duration_since(os::call_began())
        });
        repository
            .as_ref()
            .is_some_and(|named| gh.is_private(&to.folder, named, left) == Some(true))
    })
}

fn sends_to_a_public_place(call: &Call, known: &Known, gh: &Gh) -> bool {
    call.ran
        .iter()
        .filter(|found| may_send_out(&found.ran.program, &found.ran.args))
        .any(|found| {
            let folder = found.folder.clone().unwrap_or_default();
            !GoesTo::of(found, &folder).is_ok_and(|to| is_left_alone(&to, call, known, gh))
        })
}

fn told_of(call: &Call, known: &Known, gh: &Gh) -> anyhow::Result<(Vec<Told>, Vec<String>)> {
    let Read { going, not_read } = read(call, known)?;
    let mut told: Vec<Told> = Vec::new();
    for Going {
        to, told: of_it, ..
    } in going
    {
        let of_it = but_for_what_is_public(of_it, &to, call.moment);
        if of_it.is_empty() || is_left_alone(&to, call, known, gh) {
            continue;
        }
        for one in of_it {
            if !told.contains(&one) {
                told.push(one);
            }
        }
    }
    Ok((told, not_read))
}

fn looked(call: &Call, known: &Known, gh: &Gh) -> anyhow::Result<Option<Found>> {
    let (told, mut not_read) = told_of(call, known, gh)?;
    if !told.is_empty() {
        return Ok(Some(refused(&told)));
    }
    not_read.extend(known.not_read());
    let is_told = !not_read.is_empty() && sends_to_a_public_place(call, known, gh);
    Ok(is_told.then(|| not_looked_through(&not_read.join("; "))))
}

fn looked_after(call: &mut Call, known: &Known, gh: &Gh) -> anyhow::Result<Option<WhatRan>> {
    call.moment = Moment::AfterItSent;
    let (sent, mut not_read) = told_of(call, known, gh)?;
    call.moment = Moment::AfterItCommitted;
    let (mut committed, committed_unread) = told_of(call, known, gh)?;
    committed.retain(|told| !sent.contains(told));
    if !sent.is_empty() || !committed.is_empty() {
        return Ok(Some(may_have_sent(&sent, &committed)));
    }
    not_read.extend(committed_unread);
    not_read.extend(known.not_read());
    let is_told = !not_read.is_empty() && sends_to_a_public_place(call, known, gh);
    Ok(is_told.then(|| went_unlooked(&not_read.join("; "))))
}

fn all_named(told: &[Told]) -> String {
    let mut named: Vec<String> = told
        .iter()
        .take(NAMED_AT_MOST)
        .map(Told::in_words)
        .collect();
    if told.len() > NAMED_AT_MOST {
        named.push(format!("and {} more", told.len() - NAMED_AT_MOST));
    }
    named.join("; ")
}

fn is_in_an_earlier_commit(told: &Told) -> bool {
    matches!(
        told.place,
        Place::File {
            commit: Some(_),
            ..
        } | Place::MessageOfACommit(Some(_))
    )
}

fn refused(told: &[Told]) -> Found {
    let mut ways_out = vec![WRITE_IT_WITHOUT];
    if told.iter().any(|told| told.place == Place::BranchName) {
        ways_out.push("Rename the branch with git branch -m NEW-NAME.");
    }
    if told.iter().any(is_in_an_earlier_commit) {
        ways_out.push("Take it out of the commit named, by amending it or by making the commits again without it: a later commit that removes it still sends the earlier one along.");
    }
    Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason: Secrets::default().hide(&format!(
                "This would send out what is kept private: {}.",
                all_named(told)
            )),
            instead: ways_out.join(" "),
        },
    }
}

fn may_have_sent(sent: &[Told], committed: &[Told]) -> WhatRan {
    let mut happened = Vec::new();
    let mut undo = Vec::new();
    if !sent.is_empty() {
        happened.push(format!(
            "This may have sent out what is kept private: {}.",
            all_named(sent)
        ));
        undo.push("Tell the person now what went out and where, and take it back out of the text, the commit or the branch name as far as they agree to.");
    }
    if !committed.is_empty() {
        happened.push(format!(
            "The newest commits here, which this call may have made, or their branch hold what is kept private: {}.",
            all_named(committed)
        ));
        undo.push("Before anything is pushed, amend the commit or make the commits again without it, and rename a branch with git branch -m NEW-NAME.");
    }
    WhatRan {
        happened: Secrets::default().hide(&happened.join(" ")),
        undo: undo.join(" "),
        next_time: format!("{WRITE_IT_WITHOUT} {LOOK_FIRST}"),
    }
}

fn on_one_line(why: &str) -> String {
    let words: Vec<&str> = why.split_whitespace().collect();
    Secrets::default().hide(&words.join(" "))
}

fn not_looked_through(why: &str) -> Found {
    Found {
        answer: Answer::Warn,
        advice: Advice {
            reason: format!(
                "What this sends out was not fully looked through for words kept private: {}.",
                on_one_line(why)
            ),
            instead: format!("Nothing was found in the part that was read. {LOOK_FIRST}"),
        },
    }
}

fn went_unlooked(why: &str) -> WhatRan {
    WhatRan {
        happened: format!(
            "What this committed or sent out was not fully looked through for words kept private: {}.",
            on_one_line(why)
        ),
        undo: String::from(
            "Nothing was found in the part that was read. Look through the rest yourself, and tell the person of anything private that went out.",
        ),
        next_time: String::from(LOOK_FIRST),
    }
}

#[cfg(test)]
mod tests;
