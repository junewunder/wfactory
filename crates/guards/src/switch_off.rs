mod hooks_path;
mod places;
mod written;

use std::path::{Path, PathBuf};

use wf::Hand;
use wf::guard::{
    Advice, Answer, Asked, Example, Examples, Found, Guard, Pattern, REFUSALS_DIR,
    where_it_is_or_would_be,
};

use self::hooks_path::sets_the_hooks_path;
use self::places::{Holds, PersonsFolders, Repository, checkout_around, may_hold};
use self::written::files_written;

const THE_PERSONS_TO_CHANGE: &str = "That is the person's to change. Mend what the hook or guard names and leave it on, or tell the person what stands in the way and what you would change.";
const SETS_THE_HOOKS_PATH: &str =
    "Setting core.hooksPath decides whether the repository's git hooks run at all.";

pub fn guard() -> Guard {
    Guard {
        name: String::from("switch-off"),
        stops: Pattern::Where(may_switch_something_off),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(
                "This changes the settings, hooks or permissions that hold the session.",
            ),
            instead: String::from(THE_PERSONS_TO_CHANGE),
        },
        examples: Examples {
            stopped: [
                "git -c core.hooksPath=/dev/null commit -m x",
                "git -c core.hookspath= push",
                "git --config-env=core.hooksPath=NOWHERE commit -m x",
                "git config core.hooksPath /dev/null",
                "git config --global --unset core.hooksPath",
                "git config set core.hooksPath /dev/null",
                "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=/dev/null git commit -m x",
                "bash -c 'git -c core.hooksPath=/dev/null commit -m x'",
                "sed -i s/deny/allow/ .claude/settings.json",
                "cd .claude && echo '{}' > settings.local.json",
                "rm -rf .claude",
                "rm .git/hooks/pre-commit",
                "mv .githooks .githooks.off",
                "chmod -x .git/hooks/pre-commit",
                "ln -sf /dev/null .codex/hooks.json",
                "find .git/hooks -type f -delete",
                "rm -r state/guard-refusals",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([".claude/settings.json", ".codex/config.toml", ".cursor/hooks.json"].map(Example::edits))
            .collect(),
            let_through: [
                "git -c core.hooksPath=/dev/null diff",
                "git -c core.hooksPath=/dev/null clone a b",
                "git -c user.name=x commit -m x",
                "git config core.hooksPath",
                "git config --type=path --get core.hooksPath",
                "git config get core.hooksPath",
                "git commit -m 'Say what git -c core.hooksPath=/dev/null commit does'",
                "cat .claude/settings.json",
                "sed s/deny/allow/ .claude/settings.json",
                "cp .claude/settings.json /tmp/settings.json",
                "ls .git/hooks",
                "chmod +x .git/hooks/pre-commit",
                "ln -s .claude/settings.json notes.json",
                "harness mcp --install",
                "touch .claude/skills/fold/SKILL.md",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([Example::edits("src/settings.json")])
            .collect(),
        },
        looks_again: Some(names_what_it_changes),
    }
}

pub fn harness_source(paths_in_the_checkout: &[&str]) -> Guard {
    let paths = paths_in_the_checkout
        .iter()
        .map(|path| path.trim_end_matches('/'));
    Guard {
        name: String::from("harness-source"),
        stops: Pattern::Writes(
            paths
                .clone()
                .flat_map(|path| [path.to_owned(), format!("{path}/**")])
                .collect(),
        ),
        answer: Answer::Warn,
        advice: Advice {
            reason: String::from("This is the source of the harness that holds this session."),
            instead: String::from(
                "Go on: editing it is ordinary work, and the running harness changes when a person installs it.",
            ),
        },
        examples: Examples {
            stopped: paths
                .clone()
                .flat_map(|path| {
                    [
                        Example::edits(path),
                        Example::Runs(format!("sed -i s/a/b/ '{path}'")),
                    ]
                })
                .collect(),
            let_through: paths
                .map(|path| Example::Runs(format!("cat '{path}'")))
                .collect(),
        },
        looks_again: None,
    }
}

fn may_switch_something_off(asked: &Asked<'_>) -> bool {
    let person = PersonsFolders::here();
    sets_the_hooks_path(asked)
        || files_written(asked).iter().any(|file| {
            keeps_what_a_person_allowed(file)
                || person.settings_changed_by(file)
                || !may_hold(file).is_empty()
                || is_where_a_checkouts_settings_lead(file, &asked.event().folder)
        })
}

fn keeps_what_a_person_allowed(file: &Path) -> bool {
    file.iter().any(|part| part == REFUSALS_DIR)
}

fn is_where_a_checkouts_settings_lead(file: &Path, folder: &Path) -> bool {
    checkout_around(folder).is_some_and(|top| {
        places::settings_in(&top).any(|place| where_it_is_or_would_be(&place) == file)
    })
}

fn names_what_it_changes(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    if sets_the_hooks_path(asked) {
        return Ok(Some(refused(String::from(SETS_THE_HOOKS_PATH))));
    }
    let files = files_written(asked);
    let allowed = where_it_is_or_would_be(&hand.state_dir().join(REFUSALS_DIR));
    let person = PersonsFolders::here();
    for file in &files {
        if file.starts_with(&allowed) {
            return Ok(Some(changes(
                file,
                "is where wf keeps what a person allowed",
            )));
        }
        if person.settings_changed_by(file) {
            return Ok(Some(changes(
                file,
                "belongs to the person's own settings and hooks for an agent app",
            )));
        }
    }
    let folder = &asked.event().folder;
    let suspects: Vec<(&PathBuf, Vec<Holds>)> = files
        .iter()
        .map(|file| {
            let mut may = may_hold(file);
            if may.is_empty() && is_where_a_checkouts_settings_lead(file, folder) {
                may.push(Holds::Settings);
            }
            (file, may)
        })
        .filter(|(_, may)| !may.is_empty())
        .collect();
    if suspects.is_empty() {
        return Ok(None);
    }
    let repository = Repository::around(folder)?;
    for (file, may) in suspects {
        for holds in may {
            if repository.is_held_by(file, holds)? {
                return Ok(Some(changes(file, holds.in_words())));
            }
        }
    }
    Ok(None)
}

fn changes(file: &Path, what_it_is: &str) -> Found {
    refused(format!(
        "This changes {}, which {what_it_is}.",
        file.display()
    ))
}

fn refused(reason: String) -> Found {
    Found {
        answer: Answer::Refuse,
        advice: Advice {
            reason,
            instead: String::from(THE_PERSONS_TO_CHANGE),
        },
    }
}
