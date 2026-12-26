use os::LetterCase;
use wf::guard::Asked;
use wf::report::shell::git::{GitWords, is_read_only};
use wf::report::shell::{Scope, pipelines};

use super::written::files_written;

const SETTING: &str = "core.hookspath";
const SETS_FOR_ONE_COMMAND: &str = "-c";
const SETS_FROM_A_VARIABLE: &str = "--config-env";
const SETS_BY_VARIABLES: [&str; 2] = ["GIT_CONFIG_KEY_", "GIT_CONFIG_PARAMETERS"];
const MAKES_A_REPOSITORY: [&str; 2] = ["clone", "init"];
const CONFIG: &str = "config";
const CONFIG_WRITES: [&str; 6] = [
    "set",
    "unset",
    "--add",
    "--replace-all",
    "--unset",
    "--unset-all",
];
const CONFIG_FILES: [&str; 4] = [
    ".git/config",
    ".git/config.worktree",
    ".gitconfig",
    "git/config",
];

pub fn sets_the_hooks_path(asked: &Asked<'_>) -> bool {
    let git: Vec<GitWords<'_>> = asked
        .ran()
        .iter()
        .filter(|ran| ran.program == "git")
        .map(|ran| GitWords::of(&ran.args))
        .collect();
    git.iter().any(|words| {
        may_run_a_hook(words) && sets_it_for_this_command(words.before) || configures_it(words)
    }) || git.iter().any(may_run_a_hook) && sets_it_by_variables(asked)
        || writes_it_into_a_config_file(asked)
}

fn names_it(word: &str) -> bool {
    word.split('=')
        .next()
        .is_some_and(|key| key.eq_ignore_ascii_case(SETTING))
}

fn mentions_it(text: &str) -> bool {
    text.to_ascii_lowercase().contains("hookspath")
}

fn may_run_a_hook(words: &GitWords<'_>) -> bool {
    let alone: Vec<String> = std::iter::once(words.name.to_owned())
        .chain(words.args.iter().cloned())
        .collect();
    !words.name.is_empty() && !MAKES_A_REPOSITORY.contains(&words.name) && !is_read_only(&alone)
}

fn sets_it_for_this_command(before_the_subcommand: &[String]) -> bool {
    let joined = before_the_subcommand.iter().any(|word| {
        word.strip_prefix(SETS_FROM_A_VARIABLE)
            .and_then(|rest| rest.strip_prefix('='))
            .is_some_and(names_it)
    });
    joined
        || before_the_subcommand.windows(2).any(|pair| {
            [SETS_FOR_ONE_COMMAND, SETS_FROM_A_VARIABLE].contains(&pair[0].as_str())
                && names_it(&pair[1])
        })
}

fn configures_it(words: &GitWords<'_>) -> bool {
    if words.name != CONFIG {
        return false;
    }
    let Some(at) = words.args.iter().position(|word| names_it(word)) else {
        return false;
    };
    let (before, after) = (&words.args[..at], &words.args[at + 1..]);
    let reads = before
        .iter()
        .any(|word| word == "get" || word.starts_with("--get"));
    let writes = before
        .iter()
        .any(|word| CONFIG_WRITES.contains(&word.as_str()));
    writes || !reads && after.iter().any(|word| !word.starts_with('-'))
}

fn sets_it_by_variables(asked: &Asked<'_>) -> bool {
    let Some(text) = asked.command_and_scripts().filter(|text| mentions_it(text)) else {
        return false;
    };
    let scope = Scope::default();
    pipelines(&text)
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .flat_map(|simple| scope.sets(simple))
        .any(|set| {
            SETS_BY_VARIABLES
                .iter()
                .any(|name| set.name.starts_with(name))
                && set.value.iter().flatten().any(|value| mentions_it(value))
        })
}

fn writes_it_into_a_config_file(asked: &Asked<'_>) -> bool {
    let says_it = match asked.command_and_scripts() {
        Some(text) => mentions_it(&text),
        None => mentions_it(&asked.call().input.to_string()),
    };
    says_it
        && files_written(asked)
            .iter()
            .map(|file| LetterCase::around(file).as_compared(file))
            .any(|file| CONFIG_FILES.iter().any(|config| file.ends_with(config)))
}
