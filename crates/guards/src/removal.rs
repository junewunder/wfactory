mod places;
mod words;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, WhatRan,
};

use self::places::{
    MOST_ENTRIES_READ, Protected, Search, may_have_removed_what_is_held, place_removed, what_is_in,
    work_found_nowhere_else,
};
use self::words::{Target, targets};

const NAME_THE_FOLDERS_INSIDE: &str =
    "Name the files or folders inside it that you mean, each by its own path.";
const SAVE_THE_WORK_FIRST: &str = "Commit and push what it holds, or move it aside with mv. If it may go for good, that is the person's to say.";

const LONGEST_TIME_TO_ANSWER: Duration = Duration::from_millis(200);
const SHARE_OF_THE_TIME_TO_ANSWER: u32 = 5;

pub fn guard() -> Guard {
    Guard {
        name: String::from("removal"),
        stops: Pattern::Where(may_remove_what_is_held),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This may remove the home folder, a checkout or work that is found nowhere else.",
            ),
            instead: String::from(NAME_THE_FOLDERS_INSIDE),
        },
        examples: Examples {
            stopped: [
                "rm -rf /",
                "rm -rf ~",
                "rm -rf ~/",
                "rm -rf \"$HOME\"/*",
                "rm -r .",
                "rm -rf *",
                "rm -rf ..",
                "rm -rf .git",
                "rm -rf src/../../b",
                "sudo rm --recursive --force ../b",
                "bash -c 'rm -fr ../b'",
                "rm -rf $UNSET_BEFORE_THIS_CALL/build",
                "rm -rf -- \"${UNSET_BEFORE_THIS_CALL}\"/*",
                "find $UNSET_BEFORE_THIS_CALL/build -name '*.o' -delete",
                "rm -rf ${UNSET_BEFORE_THIS_CALL%/}/build",
                "rm -rf ${UNSET_BEFORE_THIS_CALL:-}/build",
                "ls src | xargs -I{} rm -rf $UNSET_BEFORE_THIS_CALL/{}",
                "rm -rf {target,../b}",
                "rm -rf ~/{projects/b,old}",
                "cd $HOME && rm -rf *",
                "cd \"$HOME\" && rm -rf .",
                "cd $UNSET_BEFORE_THIS_CALL && rm -rf *",
                "find . -not -path './.git/*' -delete",
                "find ~ -mindepth 1 ! -name keep -delete",
                "find . -name keep -o -delete",
                "find .. -delete",
                "find ../b -mindepth 1 -type f -delete",
                "rsync -a --delete out/ ..",
                "rsync -a --exclude x --delete-after out/ ../b/",
            ]
            .map(Example::runs)
            .into(),
            let_through: [
                "rm -rf target node_modules",
                "rm -rf ./build/*",
                "rm ../b",
                "rm -f $UNSET_BEFORE_THIS_CALL/a",
                "OUT=build; rm -rf $OUT/x",
                "rm -rf \"$(mktemp -d)\"",
                "T=$(mktemp -d); rm -rf $T/x",
                "for d in a b; do rm -rf $d/x; done",
                "while read -r d; do rm -rf \"$d\"; done < list",
                ". ./env.sh; rm -rf $UNSET_BEFORE_THIS_CALL/build",
                "rm -rf \"${UNSET_BEFORE_THIS_CALL:?}/build\"",
                "rm -rf \"${UNSET_BEFORE_THIS_CALL:-build}/x\"",
                "rm -rf ${UNSET_BEFORE_THIS_CALL:+-v} build",
                "ls | xargs -I{} rm -rf build/{}",
                "rm -rf {target,node_modules/a}",
                "cd \"$(mktemp -d)\" && rm -rf *",
                "cd \"${UNSET_BEFORE_THIS_CALL:?}\" && rm -rf *",
                "find . -name '*.orig' -delete",
                "find . \\( -name '*.orig' -o -name '*.rej' \\) -delete",
                "find . -name '*.orig' ! -path './a/*' -delete",
                "find .. -name a",
                "find . -name node_modules -exec rm -rf {} +",
                "ls | xargs rm -rf",
                "rsync -a out/ ..",
                "rsync -an --delete out/ ..",
                "rsync -a --delete out/ host:/srv/",
                "rsync -a --delete ../b/ out/",
                "git commit -m 'rm -rf /'",
                "ssh host rm -rf /srv/x",
            ]
            .map(Example::runs)
            .into(),
        },
        looks_again: Some(names_what_it_would_remove),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(says_what_it_may_have_removed)),
        at_git: None,
    }
}

fn says_what_it_may_have_removed(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    if !may_have_removed_what_is_held(removed(asked), &asked.event().folder, hand.root().ok()) {
        return Ok(None);
    }
    Ok(Some(WhatRan {
        happened: String::from(
            "This may have removed the home folder, a checkout or work that is found nowhere else.",
        ),
        undo: String::from(
            "git restore brings back files that were committed, and git worktree add a work tree that was removed. Tell the person at once what else was in there, since git has no copy of it.",
        ),
        next_time: String::from(
            "Commit and push what a checkout holds before you remove it, and name the files or folders you mean, each by its own path.",
        ),
    }))
}

fn removed(asked: &Asked<'_>) -> Vec<Target> {
    let environment = |name: &str| match name {
        "HOME" => std::env::home_dir().map(|home| home.to_string_lossy().into_owned()),
        name => std::env::var(name).ok(),
    };
    asked.command_and_scripts().map_or_else(Vec::new, |text| {
        targets(&text, &asked.ran_with_folders_as_named(), &environment)
    })
}

fn may_remove_what_is_held(asked: &Asked<'_>) -> bool {
    let looks_at_the_files = asked.time_left().is_some();
    removed(asked)
        .iter()
        .any(|target| looks_at_the_files || target.may_be_held(&asked.event().folder))
}

struct Lost {
    reason: String,
    instead: String,
}

struct Look {
    targets: Vec<Target>,
    folders: Vec<PathBuf>,
}

type Told = mpsc::Sender<anyhow::Result<Lost>>;

fn names_what_it_would_remove(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let look = Look {
        targets: removed(asked),
        folders: [Some(asked.event().folder.as_path()), hand.root().ok()]
            .into_iter()
            .flatten()
            .map(Path::to_path_buf)
            .collect(),
    };
    let mut first_failure = None;
    let mut reasons = Vec::new();
    let mut instead = BTreeSet::new();
    for lost in found_in_time(look, asked)? {
        match lost {
            Ok(lost) => {
                reasons.push(lost.reason);
                instead.insert(lost.instead);
            }
            Err(error) => {
                first_failure.get_or_insert(error);
            }
        }
    }
    if reasons.is_empty() {
        return first_failure.map_or(Ok(None), Err);
    }
    Ok(Some(Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason: format!(
                "This would remove what is not to be lost:\n- {}\n",
                reasons.join("\n- ")
            ),
            instead: instead.into_iter().collect::<Vec<_>>().join("\n"),
        },
    }))
}

fn found_in_time(look: Look, asked: &Asked<'_>) -> anyhow::Result<Vec<anyhow::Result<Lost>>> {
    let (told, answers) = mpsc::channel();
    let to_answer = asked.time_left().map_or(Duration::ZERO, |left| {
        LONGEST_TIME_TO_ANSWER.min(left / SHARE_OF_THE_TIME_TO_ANSWER)
    });
    std::thread::Builder::new()
        .name(String::from("removal look"))
        .spawn(move || look.tells(&told))
        .context("cannot start the thread that looks at what would be removed")?;
    let mut found = Vec::new();
    loop {
        let next = match asked.time_left() {
            Some(left) => answers.recv_timeout(left.saturating_sub(to_answer)),
            None => answers
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match next {
            Ok(lost) => found.push(lost),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(found),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                found.push(Err(anyhow::anyhow!(
                    "not all it would remove was looked at in the time this hook has"
                )));
                return Ok(found);
            }
        }
    }
}

impl Look {
    fn tells(self, told: &Told) {
        let home = std::env::home_dir();
        let protected = Protected::around(home.clone(), &self.folders);
        let home = home.unwrap_or_default();
        let (patterns, named): (Vec<Target>, Vec<Target>) = self
            .targets
            .into_iter()
            .partition(|target| matches!(target, Target::Pattern { .. }));
        let mut seen = BTreeSet::new();
        let mut places = Vec::new();
        for some in std::iter::once(named).chain(patterns.into_iter().map(Target::filled_in)) {
            let mut one_is_held = false;
            for target in some {
                let held = match target {
                    Target::Path {
                        path,
                        follows_a_link,
                    } => {
                        let Some(place) = place_removed(&path, follows_a_link) else {
                            continue;
                        };
                        if !seen.insert(place.clone()) {
                            continue;
                        }
                        let held = protected.holds(&place);
                        places.push(place);
                        held.map(|reason| Lost {
                            reason,
                            instead: String::from(NAME_THE_FOLDERS_INSIDE),
                        })
                    }
                    target => begins_with_nothing(&target, &self.folders, &home),
                };
                if let Some(lost) = held {
                    one_is_held = true;
                    if told.send(Ok(lost)).is_err() {
                        return;
                    }
                }
            }
            if one_is_held {
                return;
            }
        }
        let mut described = BTreeSet::new();
        for repository in Search::through(places, MOST_ENTRIES_READ) {
            let lost = match work_found_nowhere_else(&repository.folder) {
                Ok(None) => continue,
                Ok(Some(work)) => {
                    let place = repository.inside;
                    let mut reason = format!("{}: {work}.", place.display());
                    if !described.contains(&place) {
                        reason = format!("{reason} {}", what_is_in(&place));
                        described.insert(place);
                    }
                    Ok(Lost {
                        reason,
                        instead: String::from(SAVE_THE_WORK_FIRST),
                    })
                }
                Err(error) => Err(error),
            };
            if told.send(lost).is_err() {
                return;
            }
        }
    }
}

fn begins_with_nothing(target: &Target, folders: &[PathBuf], home: &Path) -> Option<Lost> {
    let what_is_there = |place: &Path| {
        if place.symlink_metadata().is_ok() {
            what_is_in(place)
        } else {
            String::new()
        }
    };
    let (variable, what) = match target {
        Target::BeginsWithAnUnsetVariable {
            variable,
            comes_out,
        } if comes_out.is_empty() => (
            variable,
            String::from("the path that begins with it comes out empty."),
        ),
        Target::BeginsWithAnUnsetVariable {
            variable,
            comes_out,
        } => {
            let place = folders
                .first()
                .map_or_else(|| PathBuf::from(comes_out), |from| from.join(comes_out));
            let what = what_is_there(&place);
            (
                variable,
                format!("the path that begins with it becomes {comes_out}. {what}"),
            )
        }
        Target::AfterACdToAnUnsetVariable {
            variable,
            folder_comes_out,
            below_it,
        } => {
            let (leads, folder) = if folder_comes_out.is_empty() {
                ("the home folder, as cd alone does", home.to_path_buf())
            } else {
                ("another folder than meant", PathBuf::from(folder_comes_out))
            };
            let what = what_is_there(&folder);
            let folder = folder.display();
            (
                variable,
                format!(
                    "the cd that begins with it may lead to {leads}, {folder}, and {below_it} would be removed there. {what}"
                ),
            )
        }
        Target::Path { .. } | Target::Pattern { .. } => return None,
    };
    Some(Lost {
        reason: format!(
            "${variable} is set neither in this call nor in the environment, so {}",
            what.trim_end()
        ),
        instead: format!(
            "Each shell call starts anew, without the variables of earlier calls. Set {variable} in this same call, and write ${{{variable}:?}} so that the shell stops if it is empty."
        ),
    })
}

#[cfg(test)]
mod tests;
