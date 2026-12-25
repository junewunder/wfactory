use std::path::{Path, PathBuf};

use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{App, Call, Ended, Event};
use wf::report::shell::{Pipeline, Scope, Simple, git, pipelines};

const HOME: &str = "~/";
const RUNS_HIDDEN_WORDS: [&str; 6] = ["$(", "`", "<(", ">(", "()", "<<"];
const ONLY_READ: [&str; 34] = [
    "[", "[[", "basename", "cat", "cd", "cmp", "cut", "df", "diff", "dirname", "du", "echo",
    "egrep", "false", "fgrep", "file", "grep", "head", "id", "jq", "ls", "nl", "ps", "pwd",
    "readlink", "realpath", "sleep", "stat", "tail", "test", "tr", "true", "wc", "which",
];
const FIND_WRITES_OR_RUNS: [&str; 5] = ["-delete", "-exec", "-ok", "-fprint", "-fls"];

pub struct Edits {
    pub files: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
}

pub struct Place {
    pub tree: WorkTree,
    pub only: Option<Edits>,
}

pub fn may_change_files(app: App, call: &Call) -> bool {
    match app.shell_command(call) {
        Some(command) => !only_reads(command),
        None => !app.has_a_tool_that_changes_no_file(call),
    }
}

fn only_reads(command: &str) -> bool {
    !RUNS_HIDDEN_WORDS
        .iter()
        .any(|hidden| command.contains(hidden))
        && pipelines(command)
            .iter()
            .flat_map(|pipeline| &pipeline.commands)
            .all(|simple| !simple.writes_file(None) && runs_a_reader(simple))
}

fn runs_a_reader(simple: &Simple) -> bool {
    let words = simple.program_and_arguments_after_keywords_and_assignments();
    let Some((program, args)) = words.split_first() else {
        return simple.is_only_data() || simple.only_sets_variables();
    };
    match *program {
        "find" => !args.iter().any(|arg| {
            FIND_WRITES_OR_RUNS
                .iter()
                .any(|writes| arg.starts_with(writes))
        }),
        "rg" => !args
            .iter()
            .any(|arg| arg.starts_with("--pre") || arg.starts_with("--hostname-bin")),
        "sed" => {
            matches!(args, ["-n", lines, ..] if prints_lines(lines))
                && !args[2..].iter().any(|arg| arg.starts_with('-'))
        }
        "git" => {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            git::is_read_only(&args)
        }
        program => ONLY_READ.contains(&program),
    }
}

fn prints_lines(script: &str) -> bool {
    script.ends_with('p')
        && script
            .chars()
            .all(|letter| letter.is_ascii_digit() || ",;$ p".contains(letter))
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

    use super::{files_named, only_reads};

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

    #[test]
    fn a_command_that_may_write_is_never_taken_for_one_that_only_reads() {
        for reads in [
            "ls",
            "ls -la src 2>/dev/null | head -5",
            "cat a && grep -n x b",
            "cd src && sed -n '1,5p' a",
            "git status --short; git log -3 | cat",
            "git -C ../a diff",
            "find . -name '*.rs'",
            "LC_ALL=C ls",
            "files=(a cargo); f=a; cat \"${files[@]}\" $f",
            "((n = 1 + 2)); ls",
            "[[ -f a && -f cargo ]] && ls",
        ] {
            assert!(only_reads(reads), "{reads}");
        }
        for may_write in [
            "make",
            "./ls",
            "ls > listing",
            "ls | tee listing",
            "ls | xargs rm",
            "echo $(rm a)",
            "cat <(rm a)",
            "ls() { rm a; }; ls",
            "cat <<END\n$(rm a)\nEND",
            "sed -n 's/a/b/w c' a",
            "sed -n -i 1p a",
            "sed -n 1p a -i",
            "find . -delete",
            "find . -execdir rm {} +",
            "rg --pre ./x a",
            "git stash",
            "git -c alias.x='!rm a' x",
            "git diff --output=a",
            "sh -c 'rm a'",
            "timeout 5 rm a",
            "!(cargo fmt)",
            "((cargo fmt) || true)",
            "if(cargo fmt) then ls; fi",
            "ls [[ ; cargo fmt",
            "case a in(a) cargo fmt;; esac",
        ] {
            assert!(!only_reads(may_write), "{may_write}");
        }
    }
}
