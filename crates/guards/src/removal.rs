mod places;
mod words;

use std::collections::BTreeSet;
use std::path::Path;

use wf::Hand;
use wf::guard::{Advice, Answer, Asked, Example, Examples, Found, Guard, Pattern};

use self::places::{Protected, Why, what_is_in};
use self::words::{Target, targets};

const NAME_THE_FOLDERS_INSIDE: &str =
    "Name the files or folders inside it that you mean, each by its own path.";
const SAVE_THE_WORK_FIRST: &str = "Commit and push what it holds, or move it aside with mv. If it may go for good, that is the person's to say.";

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
                "find . -name '*.orig' -delete",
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
    }
}

fn removed(asked: &Asked<'_>) -> Vec<Target> {
    let environment = |name: &str| match name {
        "HOME" => std::env::home_dir().map(|home| home.to_string_lossy().into_owned()),
        name => std::env::var(name).ok(),
    };
    asked.command().map_or_else(Vec::new, |command| {
        targets(command, &asked.ran_in_folders(), &environment)
    })
}

fn may_remove_what_is_held(asked: &Asked<'_>) -> bool {
    let is_about_to_run = asked.time_left().is_some();
    removed(asked)
        .iter()
        .any(|target| is_about_to_run || target.may_be_held(&asked.event().folder))
}

fn names_what_it_would_remove(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    let folders: Vec<&Path> = [Some(asked.event().folder.as_path()), hand.root().ok()]
        .into_iter()
        .flatten()
        .collect();
    let protected = Protected::around(std::env::home_dir(), &folders);
    let mut first_failure = None;
    let mut reasons = Vec::new();
    let mut instead = BTreeSet::new();
    for target in removed(asked) {
        match target {
            Target::BeginsWithAnUnsetVariable {
                variable,
                comes_out,
            } => {
                let what = if comes_out.is_empty() {
                    String::from("comes out empty.")
                } else {
                    let place = asked.event().folder.join(&comes_out);
                    format!("becomes {comes_out}. {}", what_is_in(&place))
                };
                reasons.push(format!(
                    "${variable} is set neither in this call nor in the environment, so the path that begins with it {what}"
                ));
                instead.insert(format!(
                    "Each shell call starts anew, without the variables of earlier calls. Set {variable} in this same call, and write ${{{variable}:?}} so that the shell stops if it is empty."
                ));
            }
            Target::Path {
                path,
                follows_a_link,
            } => match protected.holds(&path, follows_a_link) {
                Ok(None) => {}
                Ok(Some(held)) => {
                    reasons.push(held.in_words);
                    instead.insert(String::from(match held.why {
                        Why::HoldsTheSession => NAME_THE_FOLDERS_INSIDE,
                        Why::HoldsWorkFoundNowhereElse => SAVE_THE_WORK_FIRST,
                    }));
                }
                Err(error) => {
                    first_failure.get_or_insert(error);
                }
            },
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

#[cfg(test)]
mod tests;
