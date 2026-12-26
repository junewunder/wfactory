mod hooks_path;
mod places;
mod written;

use std::path::Path;

use os::LetterCase;
use wf::Hand;
use wf::guard::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, REFUSALS_DIR,
    WAYS_DIR, WhatRan, where_it_is_or_would_be,
};

use self::hooks_path::sets_the_hooks_path;
pub use self::places::checkout_around;
use self::places::{PersonsFolders, Repository, has_a_name_that_may_hold};
use self::written::files_written;
pub use self::written::{files_changed_as_named, named_by, searched_by_find};

const THE_PERSONS_TO_CHANGE: &str = "That is the person's to change. Mend what the hook or guard names and leave it on, or tell the person what stands in the way and what you would change.";
const KEEP_WHAT_A_PERSON_ALLOWED: [&str; 2] = [REFUSALS_DIR, WAYS_DIR];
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
                "ln -sf /dev/null ~/.claude/settings.json",
                "chmod -R -x .git/hooks",
                "chmod -v -x .git/hooks/pre-commit",
                "chmod -R 644 .git/hooks",
                "chmod a=r .git/hooks/pre-commit",
                "chmod u=rw .git/hooks/pre-commit",
                "find .git/hooks -type f -delete",
                "find -L .git/hooks -type f -exec rm {} +",
                "find .git/hooks -type f -exec chmod -x {} +",
                "find .git/hooks -type f -execdir cp /dev/null {} ';'",
                "find .git/hooks -type f -exec sh -c 'rm \"$1\"' _ {} ';'",
                "find .git/hooks -type f | xargs rm",
                "find .git/hooks -type f | xargs -I% mv % /tmp",
                "rm -r state/guard-refusals",
                "rm -r state/guard-ways",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([".claude/settings.json", ".codex/config.toml", ".cursor/hooks.json", "opencode.json", ".opencode/plugins/a.ts"].map(Example::edits))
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
                "chmod -R u=rwx,go=rx .git/hooks",
                "find .git/hooks -type f -exec cat {} +",
                "find .git/hooks -type f -exec cp {} /tmp ';'",
                "find .git/hooks -type f -exec sh -c 'cat \"$1\"' _ {} ';'",
                "find .git/hooks -type f | xargs wc -l",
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
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from("This may have changed the settings, hooks or permissions that hold the session."),
            undo: String::from("Put back what it changed, from git diff or the words of the call, and tell the person."),
            next_time: String::from(THE_PERSONS_TO_CHANGE),
        })),
        at_git: None,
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
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Tells(WhatRan {
            happened: String::from(
                "This may have changed the source of the harness that holds this session.",
            ),
            undo: String::from("There is nothing to undo."),
            next_time: String::from(
                "Go on: editing it is ordinary work, and the running harness changes when a person installs it.",
            ),
        })),
        at_git: None,
    }
}

fn may_switch_something_off(asked: &Asked<'_>) -> bool {
    if sets_the_hooks_path(asked) {
        return true;
    }
    let files = files_written(asked);
    let is_about_to_run = asked.time_left().is_some();
    if is_about_to_run {
        return !files.is_empty();
    }
    let person = PersonsFolders::here();
    files.iter().any(|file| {
        keeps_what_a_person_allowed(file)
            || person.settings_changed_by(file)
            || has_a_name_that_may_hold(file)
    })
}

fn keeps_what_a_person_allowed(file: &Path) -> bool {
    LetterCase::around(file)
        .as_compared(file)
        .iter()
        .any(|part| KEEP_WHAT_A_PERSON_ALLOWED.iter().any(|kept| part == *kept))
}

fn names_what_it_changes(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> anyhow::Result<Option<Found>> {
    if sets_the_hooks_path(asked) {
        return Ok(Some(refused(String::from(SETS_THE_HOOKS_PATH))));
    }
    let files = files_written(asked);
    let allowed = KEEP_WHAT_A_PERSON_ALLOWED
        .map(|kept| where_it_is_or_would_be(&hand.state_dir().join(kept)));
    let person = PersonsFolders::here();
    for file in &files {
        let case = LetterCase::around(file);
        if allowed
            .iter()
            .any(|allowed| case.below(allowed, file).is_some())
        {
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
    let is_in_no_checkout = checkout_around(folder).is_none();
    if files.is_empty()
        || is_in_no_checkout && !files.iter().any(|file| has_a_name_that_may_hold(file))
    {
        return Ok(None);
    }
    let mut repository = Repository::around(folder)?;
    for file in &files {
        if let Some(holds) = repository.holds_by(file)? {
            return Ok(Some(changes(file, holds.in_words())));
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
