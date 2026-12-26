use os::LetterCase;
use wf::guard::Asked;
use wf::report::shell::git::{
    GitWords, configures_the_hooks_path, is_read_only, sets_the_hooks_path_for_one_command,
};
use wf::report::shell::{Scope, pipelines};

use super::written::files_written;

const SETS_BY_VARIABLES: [&str; 2] = ["GIT_CONFIG_KEY_", "GIT_CONFIG_PARAMETERS"];
const MAKES_A_REPOSITORY: [&str; 2] = ["clone", "init"];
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
        may_run_a_hook(words) && sets_the_hooks_path_for_one_command(words.before)
            || configures_the_hooks_path(words)
    }) || git.iter().any(may_run_a_hook) && sets_it_by_variables(asked)
        || writes_it_into_a_config_file(asked)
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
