use crate::friction::Kind;
use crate::script_work::CHANGES_FILES;

const BEFORE_A_PROGRAM: [&str; 11] = [
    "do", "then", "else", "elif", "if", "while", "until", "!", "{", "(", "time",
];

const PROGRAMS: &[&str] = &[
    ":", ".", "[", "[[", "}", ")", "awk", "basename", "break", "case", "cat", "cd", "chmod", "cmp",
    "column", "command", "comm", "continue", "cp", "cut", "date", "diff", "dirname", "done", "du",
    "echo", "egrep", "esac", "exit", "export", "false", "fgrep", "fi", "file", "find", "for",
    "free", "grep", "head", "less", "ln", "ls", "mkdir", "mktemp", "mv", "nl", "nproc", "paste",
    "printf", "pwd", "read", "readlink", "realpath", "return", "rev", "rg", "rm", "rmdir", "sed",
    "seq", "set", "sleep", "sort", "source", "stat", "tac", "tail", "tee", "test", "touch", "tr",
    "tree", "true", "uniq", "unset", "uptime", "wait", "wc",
];

const GIT_COMMANDS: [&str; 16] = [
    "add",
    "blame",
    "branch",
    "cat-file",
    "diff",
    "for-each-ref",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "merge-base",
    "remote",
    "rev-list",
    "rev-parse",
    "show",
    "status",
];

pub(crate) fn is_everyday(kind: Kind, shape: &str) -> bool {
    match kind {
        Kind::Command => shape.split(" | ").all(is_everyday_command),
        Kind::InlineScript => shape == CHANGES_FILES,
        _ => false,
    }
}

pub(crate) fn is_everyday_command(command: &str) -> bool {
    let mut words = command
        .split_whitespace()
        .skip_while(|word| BEFORE_A_PROGRAM.contains(word));
    match words.next() {
        None => true,
        Some("git") => words.next().is_none_or(|sub| GIT_COMMANDS.contains(&sub)),
        Some("xargs") => words
            .find(|word| !word.starts_with(['-', '<']))
            .is_none_or(|program| PROGRAMS.contains(&program)),
        Some(program) => PROGRAMS.contains(&program),
    }
}

#[cfg(test)]
mod tests {
    use super::is_everyday;
    use crate::friction::Kind;

    #[test]
    fn reading_searching_and_moving_about_is_everyday_and_a_program_of_the_project_is_not() {
        for shape in [
            "cat <path>",
            "do echo <str>",
            "done",
            "sed -n <str> <path> | head -n <n>",
            "git log --oneline <n>",
            "xargs grep -n <str>",
        ] {
            assert!(is_everyday(Kind::Command, shape), "{shape}");
        }
        for shape in [
            "cargo fmt --all",
            "cat <path> | jq <str>",
            "git push",
            "ssh <arg> <str>",
            "do curl <path>",
        ] {
            assert!(!is_everyday(Kind::Command, shape), "{shape}");
        }
        assert!(
            !is_everyday(Kind::Read, "cat"),
            "only what a shell runs is a command"
        );
    }
}
