use std::path::{Path, PathBuf};

use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Call, Ended, Event};
use wf::report::shell::{Pipeline, Scope, Variables, everything_ran, pipelines};

const HOME: &str = "~/";
const MAKE_COMMITS: [&str; 6] = ["am", "cherry-pick", "commit", "merge", "pull", "revert"];

pub struct Edits {
    pub files: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
}

pub struct Place {
    pub tree: WorkTree,
    pub only: Option<Edits>,
}

pub fn place_of(event: &Event, call: &Call) -> Option<Place> {
    let edited = event.app.edited_files(call);
    if let Some(first) = edited.first() {
        let (tree, _) = work_tree_holding(&event.folder.join(first))?;
        let in_the_tree = |files: Vec<&Path>| {
            files
                .into_iter()
                .filter_map(|file| work_tree_holding(&event.folder.join(file)))
                .filter(|(holding, _)| *holding == tree)
                .map(|(_, place)| place)
                .collect()
        };
        let only = Edits {
            files: in_the_tree(edited),
            removed: in_the_tree(event.app.removed_files(call)),
        };
        return Some(Place {
            tree,
            only: Some(only),
        });
    }
    let begins_in = event.app.shell_command(call).map_or_else(
        || event.folder.clone(),
        |text| begins_in(text, &event.folder),
    );
    let tree = WorkTree::around(&begins_in).or_else(|| WorkTree::around(&event.folder))?;
    Some(Place { tree, only: None })
}

pub fn puts_a_stash(event: &Event, call: &Call) -> bool {
    runs_git_that(makes_a_stash, event, call)
}

pub fn asks_for_a_commit(event: &Event, call: &Call) -> bool {
    runs_git_that(makes_a_commit, event, call)
}

fn runs_git_that(does: fn(&[String]) -> bool, event: &Event, call: &Call) -> bool {
    event.app.shell_command(call).is_some_and(|command| {
        everything_ran(&pipelines(command), Variables::default())
            .iter()
            .any(|ran| ran.program == "git" && does(&ran.args))
    })
}

fn verb_and_the_word_after(args: &[String]) -> Option<(&str, Option<&str>)> {
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        match word {
            "-C" | "-c" => {
                words.next();
            }
            option if option.starts_with('-') => {}
            verb => return Some((verb, words.next())),
        }
    }
    None
}

fn makes_a_stash(args: &[String]) -> bool {
    match verb_and_the_word_after(args) {
        Some(("stash", next)) => {
            next.is_none_or(|verb| matches!(verb, "push" | "save") || verb.starts_with('-'))
        }
        _ => false,
    }
}

fn makes_a_commit(args: &[String]) -> bool {
    verb_and_the_word_after(args).is_some_and(|(verb, _)| MAKE_COMMITS.contains(&verb))
}

fn begins_in(command: &str, folder: &Path) -> PathBuf {
    let mut at = folder.to_path_buf();
    for simple in pipelines(command).iter().flat_map(|line| &line.commands) {
        let words = simple.program_and_arguments_after_keywords_and_assignments();
        let to = match (simple.changes_directory_to(), words.as_slice()) {
            (Some(to), _) => to,
            (None, ["git", "-C", to, ..]) => return entered(to, &at),
            _ => return at,
        };
        at = entered(&to, &at);
    }
    at
}

fn entered(to: &str, at: &Path) -> PathBuf {
    Some(placed(to, at))
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(|| at.to_path_buf())
}

fn placed(word: &str, at: &Path) -> PathBuf {
    match (word.strip_prefix(HOME), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        (None, Some(home)) if word == "~" => home,
        _ => at.join(word),
    }
}

pub fn files_read(event: &Event, call: &Call, ended: &Ended) -> Vec<PathBuf> {
    let mut named = Vec::new();
    if let (Some(file), Ended::Answered(_)) = (event.app.read_file(call), ended) {
        named.push(event.folder.join(file));
    }
    if let Some(command) = event.app.shell_command(call) {
        named.extend(files_named(command, &event.folder));
    }
    let mut files: Vec<PathBuf> = named
        .into_iter()
        .filter(|file| file.is_file())
        .filter_map(|file| file.canonicalize().ok())
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

fn files_named(command: &str, folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    name_files(
        &pipelines(command),
        folder.to_path_buf(),
        Scope::default(),
        &mut files,
    );
    files
}

fn name_files(pipelines: &[Pipeline], mut at: PathBuf, mut scope: Scope, files: &mut Vec<PathBuf>) {
    for simple in pipelines.iter().flat_map(|line| &line.commands) {
        scope.enter(simple);
        name_files(&simple.substitutions(), at.clone(), scope.inside(), files);
        if let Some(script) = scope.script_of(simple) {
            let given = scope.given_to(simple);
            name_files(&self::pipelines(&script), at.clone(), given, files);
        }
        if let Some(ran) = scope.ran(simple) {
            if let Some(to) = ran.changes_directory_to() {
                at = entered(to, &at);
            }
            files.extend(ran.reads().iter().map(|word| placed(word, &at)));
        }
        scope.follow(simple);
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use shell_cases::SHELL_CASES;

    use super::{files_named, makes_a_commit, makes_a_stash};

    #[test]
    fn only_a_git_stash_that_puts_work_away_makes_one() {
        let makes = |command: &str| {
            let args: Vec<String> = command.split(' ').map(str::to_owned).collect();
            makes_a_stash(&args)
        };
        for command in [
            "stash",
            "stash -u",
            "-C ../b stash push -m wip",
            "stash save wip",
        ] {
            assert!(makes(command), "{command}");
        }
        for command in [
            "stash pop",
            "stash list",
            "commit -m stash",
            "-C stash status",
        ] {
            assert!(!makes(command), "{command}");
        }
    }

    #[test]
    fn only_a_git_command_that_can_commit_asks_for_a_commit() {
        let makes = |command: &str| {
            let args: Vec<String> = command.split(' ').map(str::to_owned).collect();
            makes_a_commit(&args)
        };
        for command in ["commit -m a", "-C ../b commit", "-c a=b merge side", "pull"] {
            assert!(makes(command), "{command}");
        }
        for command in ["status", "log commit", "-C commit status", "stash"] {
            assert!(!makes(command), "{command}");
        }
    }

    #[test]
    fn each_shell_case_names_the_file_it_reads() {
        const FILE: &str = "src/a.rs";
        for case in SHELL_CASES {
            let asked = case.asked_of("make", FILE);
            assert_eq!(
                files_named(&asked.command, Path::new("/w"))
                    .contains(&PathBuf::from("/w/src/a.rs")),
                asked.reads_it,
                "{}",
                asked.command
            );
        }
    }
}
