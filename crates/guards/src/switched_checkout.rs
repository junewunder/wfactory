mod calls;
mod known;
mod sight;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use wf::first_look::WorkTree;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Followed, Found, Guard, Pattern, ToLog,
    WhatRan,
};
use wf::hook::{Event, KeptForSession, Moment};
use wf::report::shell::{RanIn, everything_ran_from};
use wf::{Hand, shell_join};

pub(crate) use self::calls::tree_of;
use self::calls::{Acting, acting, acts_on_the_branch, may_switch, touches_git};
use self::known::{Begun, Caller, Ended, Known, Sights};
use self::sight::{Head, MayAskGit, Place, Sight};
use crate::git::Git;

const DIR: &str = "known-branches";
const TITLE_AND_ID: &str = "%(contents:subject)%00%(objectname:short)";
const TITLE_AND_ID_IN_A_LOG: &str = "--format=%s%x00%h";
const SHORT_ID: usize = 10;

pub fn guard() -> Guard {
    Guard {
        name: String::from("switched-checkout"),
        stops: Pattern::Where(|asked| {
            asked
                .ran()
                .iter()
                .any(|ran| acts_on_the_branch(ran).is_some())
        }),
        answer: Answer::RefuseOnce,
        advice: Advice {
            reason: String::from(
                "Someone else switched this checkout to another branch since this session's last command here.",
            ),
            instead: String::from("Go back to the session's own branch first."),
        },
        examples: Examples {
            stopped: [
                "git commit -m 'Fix the login'",
                "git add . && git commit -qm x",
                "git merge topic",
                "git rebase main",
                "git reset --hard HEAD~1",
                "git push",
                "git pull",
                "cd a && git -C b cherry-pick topic",
                "bash -c 'git push origin HEAD'",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "git status",
                "git switch topic",
                "git checkout main",
                "git add .",
                "git push --dry-run",
                "git merge --help",
                "echo git commit",
                "cargo test",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(refuses_after_a_switch_elsewhere),
        follows_commands: Some(notes_the_branch),
        after_the_call: Some(AfterTheCall::Looks(says_which_branch_it_acted_on)),
    }
}

struct Switched<'a> {
    acting: Acting<'a>,
    left_on: Place,
    now_on: Place,
}

fn caller(event: &Event) -> Caller {
    let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &event.moment else {
        return Caller {
            call: None,
            subagent: event.subagent.clone(),
        };
    };
    Caller {
        call: call.id.clone(),
        subagent: event.subagent.clone(),
    }
}

fn kept(event: &Event, state_dir: &Path) -> KeptForSession {
    KeptForSession::in_folder(state_dir, DIR, &event.session)
}

fn switched_elsewhere<'a>(
    known: &Known,
    ran: &'a [RanIn],
    event: &Event,
    hand: &Hand<'_, ()>,
) -> Vec<Switched<'a>> {
    let by = caller(event);
    let own = kept(event, hand.state_dir());
    let switched_by_another =
        |top: &str, written: &str| another_session_switched(&own, top, written);
    let mut found: Vec<Switched<'a>> = Vec::new();
    for acting in acting(ran) {
        if found.iter().any(|found| found.acting.tree == acting.tree) {
            continue;
        }
        let Some(sight) = Sight::of(&acting.tree, MayAskGit::Yes) else {
            continue;
        };
        let top = &acting.tree.top;
        let left_on = known.left_on_before_a_switch_elsewhere(
            top,
            &sight,
            (&by, hand.now()),
            &switched_by_another,
        );
        if let (Some(left_on), Some(now_on)) = (left_on, &sight.place)
            && !acting.follows_a_switch_of_the_same_call()
        {
            found.push(Switched {
                left_on: left_on.clone(),
                now_on: now_on.clone(),
                acting,
            });
        }
    }
    found
}

fn refuses_after_a_switch_elsewhere(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let event = asked.event();
    let known: Known = kept(event, hand.state_dir()).read()?;
    let ran = asked.ran_in_folders();
    let switched = switched_elsewhere(&known, &ran, event, hand);
    if switched.is_empty() {
        return Ok(None);
    }
    let here = WorkTree::around(&event.folder);
    let reasons: Vec<String> = switched.iter().map(Switched::reason).collect();
    let ways_back: Vec<String> = switched
        .iter()
        .map(|switched| switched.way_back(here.as_ref()))
        .collect();
    Ok(Some(Found {
        answer: Answer::RefuseOnce,
        advice: Advice {
            reason: reasons.join(" "),
            instead: ways_back.join(" "),
        },
    }))
}

fn says_which_branch_it_acted_on(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let event = asked.event();
    let known: Known = kept(event, hand.state_dir()).read()?;
    let ran = asked.ran_in_folders();
    let mut switched = switched_elsewhere(&known, &ran, event, hand);
    switched.retain(|switched| {
        let is_a_commit_on_a_detached_head = matches!(
            (&switched.left_on.head, &switched.now_on.head),
            (Head::Detached(_), Head::Detached(_))
        );
        !is_a_commit_on_a_detached_head && !may_switch(&ran, &switched.acting.tree.top)
    });
    if switched.is_empty() {
        return Ok(None);
    }
    let here = WorkTree::around(&event.folder);
    let happened: Vec<String> = switched.iter().map(Switched::what_happened).collect();
    let ways_back: Vec<String> = switched
        .iter()
        .map(|switched| {
            format!(
                "To go back to {}, run `{}`.",
                in_words(&switched.left_on),
                switched.switch_back(here.as_ref())
            )
        })
        .collect();
    Ok(Some(WhatRan {
        happened: happened.join(" "),
        undo: format!(
            "See what it did there with git status and git log -1. A commit made on the wrong branch goes to the session's own with git cherry-pick. Tell the person what is left on the other. {}",
            ways_back.join(" ")
        ),
        next_time: String::from(
            "Ask git status which branch the checkout is on before such a call. If someone else works in this checkout, leave it to them and use a work tree of your own.",
        ),
    }))
}

fn notes_the_branch(followed: &Followed<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Vec<ToLog>> {
    let event = followed.event;
    let (Moment::BeforeTool(call) | Moment::AfterTool { call, .. }) = &event.moment else {
        return Ok(Vec::new());
    };
    let Some(command) = event.app.shell_command(call) else {
        return Ok(Vec::new());
    };
    let ran = everything_ran_from(command, &event.folder);
    let kept = kept(event, hand.state_dir());
    let _locked = kept.lock()?;
    let mut known: Known = kept.read().unwrap_or_default();
    let sights = sights(&known, event, &ran);
    if sights.is_empty() && known == Known::default() {
        return Ok(Vec::new());
    }
    let by = caller(event);
    let switched_by_another =
        |top: &str, written: &str| another_session_switched(&kept, top, written);
    let may_switch: BTreeSet<String> = sights
        .keys()
        .filter(|top| may_switch(&ran, top))
        .cloned()
        .collect();
    if let Moment::AfterTool { ended, .. } = &event.moment {
        let ended = Ended {
            may_have_switched: may_switch,
            still_runs: event.app.leaves_its_command_running(call, ended),
        };
        known.ends(&by, &sights, &ended, &switched_by_another);
    } else {
        let told: BTreeSet<String> = if followed.has_spoken {
            switched_elsewhere(&known, &ran, event, hand)
                .into_iter()
                .map(|switched| switched.acting.tree.top)
                .collect()
        } else {
            BTreeSet::new()
        };
        let begun = Begun {
            by,
            may_switch,
            told,
            is_refused: followed.is_refused,
        };
        known.begins(begun, &sights, hand.now(), &switched_by_another);
    }
    kept.write(&known, hand.now())?;
    Ok(known
        .into_moves()
        .into_iter()
        .map(|moved| -> ToLog { Box::new(move || moved.log()) })
        .collect())
}

fn sights(known: &Known, event: &Event, ran: &[RanIn]) -> Sights {
    let may_ask = if touches_git(ran) {
        MayAskGit::Yes
    } else {
        MayAskGit::No
    };
    let still_there = known
        .trees()
        .filter_map(|top| WorkTree::around(Path::new(top)).filter(|tree| tree.top == top));
    still_there
        .chain(WorkTree::around(&event.folder))
        .chain(ran.iter().filter_map(tree_of))
        .map(|tree| (tree.top.clone(), tree))
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .filter_map(|(top, tree)| Some((top, Sight::of(&tree, may_ask)?)))
        .collect()
}

fn another_session_switched(own: &KeptForSession, top: &str, written: &str) -> bool {
    let Ok(files) = std::fs::read_dir(&own.dir) else {
        return false;
    };
    files
        .flatten()
        .map(|file| file.path())
        .filter(|file| *file != own.file)
        .filter_map(|file| serde_json::from_slice::<Known>(&std::fs::read(file).ok()?).ok())
        .any(|other| other.switched_by_its_git(top, written))
}

impl Switched<'_> {
    fn reason(&self) -> String {
        let folder = self.acting.tree.folder();
        format!(
            "Since this session's last command in {}, someone else switched it from {} to {}, so this git {} would act on {}. {}, and {}.",
            self.acting.tree.top,
            in_words(&self.left_on),
            in_words(&self.now_on),
            self.acting.does,
            in_words(&self.now_on),
            last_commit("The last commit", folder, &self.left_on),
            last_commit("the last", folder, &self.now_on),
        )
    }

    fn what_happened(&self) -> String {
        format!(
            "Between this session's last command in {} and now, someone else switched it from {} to {}, so this git {} acted on {}.",
            self.acting.tree.top,
            in_words(&self.left_on),
            in_words(&self.now_on),
            self.acting.does,
            in_words(&self.now_on),
        )
    }

    fn switch_back(&self, here: Option<&WorkTree>) -> String {
        let folder = self.acting.tree.folder();
        let mut git = vec![String::from("git")];
        if here != Some(&self.acting.tree) {
            git.extend([String::from("-C"), self.acting.tree.top.clone()]);
        }
        git.push(String::from("switch"));
        match (&self.left_on.head, &self.left_on.commit) {
            (Head::Detached(commit), _) => git.extend([String::from("--detach"), commit.clone()]),
            (Head::Branch(name), Some(commit)) if commit_on(folder, &self.left_on).is_none() => {
                git.extend([String::from("-c"), name.clone(), commit.clone()]);
            }
            (Head::Branch(name), _) => git.push(name.clone()),
        }
        shell_join(&git)
    }

    fn way_back(&self, here: Option<&WorkTree>) -> String {
        format!(
            "To go back first, run `{}`. If someone still works there on {}, leave the checkout to them and use a work tree of your own.",
            self.switch_back(here),
            in_words(&self.now_on),
        )
    }
}

fn in_words(place: &Place) -> String {
    match &place.head {
        Head::Branch(name) => format!("the branch {name}"),
        Head::Detached(commit) => format!("a detached head at {}", short(commit)),
    }
}

fn short(commit: &str) -> &str {
    commit.get(..SHORT_ID).unwrap_or(commit)
}

fn last_commit(which: &str, folder: &Path, place: &Place) -> String {
    let on = match &place.head {
        Head::Branch(name) => format!("on {name}"),
        Head::Detached(_) => String::from("at the detached head"),
    };
    match (commit_on(folder, place), &place.commit) {
        (Some((title, id)), _) => format!("{which} {on} is {title:?} ({id})"),
        (None, Some(commit)) => {
            format!("{which} seen {on}, which is gone, is {}", short(commit))
        }
        (None, None) => format!("{which} {on} is not known, as it has none yet"),
    }
}

fn commit_on(folder: &Path, place: &Place) -> Option<(String, String)> {
    let answer = match &place.head {
        Head::Branch(name) => {
            let format = format!("--format={TITLE_AND_ID}");
            let name = format!("refs/heads/{name}");
            Git::new(folder, &["for-each-ref", &format, &name]).text()
        }
        Head::Detached(commit) => Git::new(
            folder,
            &[
                "log",
                "-1",
                "--no-show-signature",
                TITLE_AND_ID_IN_A_LOG,
                commit,
            ],
        )
        .text(),
    };
    let answer = answer.ok()?;
    let (title, id) = answer.split_once('\0')?;
    Some((title.to_owned(), id.to_owned()))
}

#[cfg(test)]
mod tests;
