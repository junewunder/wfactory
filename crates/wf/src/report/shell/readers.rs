use super::{Simple, git, pipelines};

const ONLY_READ: [&str; 34] = [
    "[", "[[", "basename", "cat", "cd", "cmp", "cut", "df", "diff", "dirname", "du", "echo",
    "egrep", "false", "fgrep", "file", "grep", "head", "id", "jq", "ls", "nl", "ps", "pwd",
    "readlink", "realpath", "sleep", "stat", "tail", "test", "tr", "true", "wc", "which",
];
const FIND_WRITES_OR_RUNS: [&str; 5] = ["-delete", "-exec", "-ok", "-fprint", "-fls"];
const RUNS_HIDDEN_WORDS: [&str; 6] = ["$(", "`", "<(", ">(", "()", "<<"];

pub fn command_only_reads(command: &str) -> bool {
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
    only_reads(program, args)
}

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

#[cfg(test)]
mod tests {
    use super::command_only_reads;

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
            assert!(command_only_reads(reads), "{reads}");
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
            assert!(!command_only_reads(may_write), "{may_write}");
        }
    }
}
