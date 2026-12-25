use super::git;

const ONLY_READ: [&str; 34] = [
    "[", "[[", "basename", "cat", "cd", "cmp", "cut", "df", "diff", "dirname", "du", "echo",
    "egrep", "false", "fgrep", "file", "grep", "head", "id", "jq", "ls", "nl", "ps", "pwd",
    "readlink", "realpath", "sleep", "stat", "tail", "test", "tr", "true", "wc", "which",
];
const FIND_WRITES_OR_RUNS: [&str; 5] = ["-delete", "-exec", "-ok", "-fprint", "-fls"];

pub fn only_reads(program: &str, args: &[&str]) -> bool {
    match program {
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
