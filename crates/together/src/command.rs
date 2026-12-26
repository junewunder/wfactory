use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Call, Ended, Event};
use wf::report::shell::git::GitWords;
use wf::report::shell::{
    Pipeline, Ran, Scope, Variables, everything_ran, everything_ran_from, only_reads, pipelines,
};

const HOME: &str = "~/";
const WAITS: &str = "sleep";
const QUICK: [&str; 27] = [
    ":", "awk", "bat", "break", "column", "continue", "cp", "date", "exit", "export", "less", "ln",
    "local", "mkdir", "mv", "popd", "printf", "pushd", "read", "return", "rm", "sed", "set",
    "sort", "tee", "touch", "uniq",
];
const KEYWORDS: [&str; 7] = ["case", "done", "esac", "fi", "for", "select", "}"];
const MAKE_COMMITS: [&str; 6] = ["am", "cherry-pick", "commit", "merge", "pull", "revert"];
const MOVES_THE_CHECKOUT: [&str; 6] = ["checkout", "merge", "pull", "rebase", "reset", "switch"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenRead {
    AtTheEnd,
    BeforeMore,
    BeforeMoreButAfterAMove,
}

#[derive(Default)]
struct Walk {
    files: Vec<(PathBuf, WhenRead)>,
    checkout_moved: bool,
}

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
    event.app.shell_command(call).is_some_and(|command| {
        everything_ran(&pipelines(command), Variables::default())
            .iter()
            .any(|ran| ran.program == "git" && makes_a_stash(&ran.args))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitsIn {
    Tree(String),
    SomewhereNotKnown,
}

pub fn asks_for_commits_in(event: &Event, call: &Call) -> BTreeSet<CommitsIn> {
    let command = event.app.shell_command(call);
    command.map_or_else(BTreeSet::new, |text| commits_asked_in(text, &event.folder))
}

fn commits_asked_in(command: &str, folder: &Path) -> BTreeSet<CommitsIn> {
    everything_ran_from(command, folder)
        .into_iter()
        .filter(|found| found.ran.program == "git" && makes_a_commit(&found.ran.args))
        .map(|found| {
            let words = GitWords::of(&found.ran.args);
            found
                .folder
                .map(|folder| words.folder_acted_in(&folder))
                .filter(|there| there.is_dir())
                .and_then(|there| WorkTree::around(&there))
                .map_or(CommitsIn::SomewhereNotKnown, |tree| {
                    CommitsIn::Tree(tree.top)
                })
        })
        .collect()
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

pub fn files_read(event: &Event, call: &Call, ended: &Ended) -> BTreeMap<PathBuf, WhenRead> {
    let mut named = Vec::new();
    if let (Some(file), Ended::Answered(_)) = (event.app.read_file(call), ended) {
        named.push((event.folder.join(file), WhenRead::AtTheEnd));
    }
    if let Some(command) = event.app.shell_command(call) {
        named.extend(files_named(command, &event.folder));
    }
    named
        .into_iter()
        .filter(|(file, _)| file.is_file())
        .filter_map(|(file, when)| Some((file.canonicalize().ok()?, when)))
        .collect()
}

fn files_named(command: &str, folder: &Path) -> Vec<(PathBuf, WhenRead)> {
    let mut walk = Walk::default();
    walk.through(&pipelines(command), folder.to_path_buf(), Scope::default());
    walk.files
}

fn is_quick(ran: &Ran) -> bool {
    let args: Vec<&str> = ran.args.iter().map(String::as_str).collect();
    let program = ran.program.as_str();
    program != WAITS
        && (QUICK.contains(&program) || KEYWORDS.contains(&program) || only_reads(program, &args))
}

fn may_move_the_checkout(ran: &Ran) -> bool {
    ran.program == "git" && MOVES_THE_CHECKOUT.contains(&GitWords::of(&ran.args).name)
}

impl Walk {
    fn through(&mut self, pipelines: &[Pipeline], mut at: PathBuf, mut scope: Scope) {
        for simple in pipelines.iter().flat_map(|line| &line.commands) {
            scope.enter(simple);
            self.through(&simple.substitutions(), at.clone(), scope.inside());
            let script = scope.script_of(simple);
            if let Some(script) = &script {
                let given = scope.given_to(simple);
                self.through(&self::pipelines(script), at.clone(), given);
            }
            if let Some(ran) = scope.ran(simple) {
                if let Some(to) = ran.changes_directory_to() {
                    at = entered(to, &at);
                }
                if script.is_none() {
                    self.goes_on_with(&ran);
                }
                let named = ran.reads();
                self.files.extend(
                    named
                        .iter()
                        .map(|word| (placed(word, &at), WhenRead::AtTheEnd)),
                );
            }
            scope.follow(simple);
        }
    }

    fn goes_on_with(&mut self, ran: &Ran) {
        let moves = may_move_the_checkout(ran);
        self.checkout_moved |= moves;
        if is_quick(ran) {
            return;
        }
        for (_, when) in &mut self.files {
            *when = match *when {
                _ if moves => WhenRead::BeforeMore,
                WhenRead::AtTheEnd if self.checkout_moved => WhenRead::BeforeMoreButAfterAMove,
                WhenRead::AtTheEnd => WhenRead::BeforeMore,
                known => known,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use shell_cases::SHELL_CASES;

    use super::{
        CommitsIn, WhenRead, commits_asked_in, files_named, makes_a_commit, makes_a_stash,
    };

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
    fn a_commit_is_asked_for_in_the_work_tree_git_would_act_in_or_somewhere_not_known() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().canonicalize().unwrap();
        for tree in ["repo/.git/refs", "repo/in/.git", "other/.git/refs"] {
            std::fs::create_dir_all(at.join(tree)).unwrap();
        }
        let tree = |name: &str| CommitsIn::Tree(at.join(name).to_str().unwrap().to_owned());
        for (command, asked) in [
            ("git commit -m a", vec![tree("repo")]),
            ("cd in && git commit -m a", vec![tree("repo")]),
            ("git -C ../other commit -m a", vec![tree("other")]),
            ("cd ../other; make; git commit -m a", vec![tree("other")]),
            (
                "sh -c 'cd ../other && git commit -m a'",
                vec![tree("other")],
            ),
            (
                "git -C ../other commit -m a; git commit -m b",
                vec![tree("other"), tree("repo")],
            ),
            (
                "git worktree add ../new; git -C ../new commit -m a",
                vec![CommitsIn::SomewhereNotKnown],
            ),
            (
                "git -C \"$there\" commit -m a",
                vec![CommitsIn::SomewhereNotKnown],
            ),
            ("sh ship.sh; git status", vec![]),
        ] {
            let found = commits_asked_in(command, &at.join("repo"));
            assert_eq!(Vec::from_iter(found), asked, "{command}");
        }
    }

    #[test]
    fn each_shell_case_names_the_file_it_reads() {
        const FILE: &str = "src/a.rs";
        for case in SHELL_CASES {
            let asked = case.asked_of("make", FILE);
            assert_eq!(
                files_named(&asked.command, Path::new("/w"))
                    .iter()
                    .any(|(file, _)| file == Path::new("/w/src/a.rs")),
                asked.reads_it,
                "{}",
                asked.command
            );
        }
    }

    #[test]
    fn the_last_read_of_a_file_is_placed_among_the_commands_that_take_time() {
        let last_read = |command: &str| {
            let read = files_named(command, Path::new("/w"));
            read.into_iter()
                .rfind(|(file, _)| file == Path::new("/w/one"))
                .map(|(_, when)| when)
        };
        for (when, commands) in [
            (
                WhenRead::AtTheEnd,
                [
                    "make; cat one",
                    "git pull && cat one | sort | head -5; echo done",
                    "cat one; make; if sed -n 1,80p one; then git log -1; fi; exit 0",
                    "sh -c 'make; cat one'",
                    "cat one $(make)",
                    "for n in 1 2; do make; cat one; done",
                ],
            ),
            (
                WhenRead::BeforeMore,
                [
                    "cat one; make",
                    "cat one; git pull",
                    "git pull; cat one; git merge side",
                    "sh -c 'cat one; make'; ls",
                    "cat one; echo $(make)",
                    "make; cat one; sleep 60",
                ],
            ),
            (
                WhenRead::BeforeMoreButAfterAMove,
                [
                    "git pull && cat one && make",
                    "git -C . merge side; cat one; make; make",
                    "git switch side; cat one; git commit -m x",
                    "cat one; git pull; cat one; make",
                    "git rebase main; sh -c 'cat one; make'",
                    "git reset --hard x; cat one; sleep 60",
                ],
            ),
        ] {
            for command in commands {
                assert_eq!(last_read(command), Some(when), "{command}");
            }
        }
    }
}
