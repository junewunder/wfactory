const PRINTS: [&str; 47] = [
    "--version",
    "-v",
    "--help",
    "-h",
    "--exec-path",
    "--html-path",
    "--man-path",
    "--info-path",
    "annotate",
    "blame",
    "cat-file",
    "check-attr",
    "check-ignore",
    "check-mailmap",
    "check-ref-format",
    "cherry",
    "count-objects",
    "describe",
    "diff",
    "diff-files",
    "diff-index",
    "diff-tree",
    "for-each-ref",
    "grep",
    "help",
    "log",
    "ls-files",
    "ls-remote",
    "ls-tree",
    "merge-base",
    "name-rev",
    "patch-id",
    "range-diff",
    "rev-list",
    "rev-parse",
    "shortlog",
    "show",
    "show-branch",
    "show-index",
    "show-ref",
    "status",
    "stripspace",
    "var",
    "verify-commit",
    "verify-tag",
    "version",
    "whatchanged",
];
const WRITE_A_FILE_OR_RUN_A_PROGRAM: [&str; 4] = [
    "--output",
    "--open-files-in-pager",
    "--upload-pack",
    "--exec",
];
const GREP_LETTERS_WITH_A_VALUE: &str = "efABCm";

struct Family {
    name: &'static str,
    reads: &'static [&'static str],
    alone_reads: bool,
}

const FAMILIES: [Family; 6] = [
    Family {
        name: "bisect",
        reads: &["log", "terms"],
        alone_reads: false,
    },
    Family {
        name: "notes",
        reads: &["list", "show"],
        alone_reads: true,
    },
    Family {
        name: "reflog",
        reads: &["show", "list", "exists"],
        alone_reads: true,
    },
    Family {
        name: "remote",
        reads: &["show", "get-url"],
        alone_reads: true,
    },
    Family {
        name: "submodule",
        reads: &["status", "summary"],
        alone_reads: true,
    },
    Family {
        name: "worktree",
        reads: &["list"],
        alone_reads: false,
    },
];
const SAYS_MORE_OR_LESS: [&str; 4] = ["-v", "--verbose", "-q", "--quiet"];

const CONFIG_SCOPES: [&str; 4] = ["--global", "--system", "--local", "--worktree"];
const CONFIG_READS: [&str; 10] = [
    "get",
    "list",
    "--get",
    "--get-all",
    "--get-regexp",
    "--get-urlmatch",
    "--get-color",
    "--get-colorbool",
    "--list",
    "-l",
];
const SYMBOLIC_REF_FLAGS: [&str; 5] = ["--short", "-q", "--quiet", "--recurse", "--no-recurse"];

pub(super) fn only_reads(name: &str, args: &[String]) -> bool {
    if writes_a_file_or_runs_a_program(name, args) {
        return false;
    }
    if let Some(family) = FAMILIES.iter().find(|family| family.name == name) {
        return family.only_reads(args);
    }
    match name {
        "config" => config_only_reads(args),
        "symbolic-ref" => symbolic_ref_only_reads(args),
        _ => PRINTS.contains(&name),
    }
}

pub(super) fn only_prints_a_copy(name: &str, args: &[String]) -> bool {
    let mut options = args.iter().take_while(|arg| *arg != "--");
    let prints = match name {
        "archive" => !options.any(|arg| {
            arg.strip_prefix('-')
                .is_some_and(|letters| !letters.starts_with('-') && letters.contains('o'))
        }),
        "format-patch" => options.any(|arg| arg == "--stdout"),
        "merge-tree" => true,
        _ => false,
    };
    prints && !writes_a_file_or_runs_a_program(name, args)
}

pub(super) fn writes_a_file_or_runs_a_program(name: &str, args: &[String]) -> bool {
    let options = args.iter().take_while(|arg| *arg != "--");
    let mut options = options.filter_map(|arg| arg.strip_prefix('-').map(|rest| (arg, rest)));
    options.any(|(whole, letters)| {
        if letters.starts_with('-') {
            let option = whole.split('=').next().unwrap_or_default();
            return option.len() > "--".len()
                && WRITE_A_FILE_OR_RUN_A_PROGRAM
                    .iter()
                    .any(|writes| writes.starts_with(option));
        }
        name == "grep"
            && letters
                .chars()
                .take_while(|letter| !GREP_LETTERS_WITH_A_VALUE.contains(*letter))
                .any(|letter| letter == 'O')
    })
}

impl Family {
    fn only_reads(&self, args: &[String]) -> bool {
        let first = args
            .iter()
            .find(|arg| !SAYS_MORE_OR_LESS.contains(&arg.as_str()));
        match first {
            None => self.alone_reads,
            Some(word) if self.reads.contains(&word.as_str()) => true,
            Some(word) => self.name == "reflog" && word.starts_with('-'),
        }
    }
}

fn config_only_reads(args: &[String]) -> bool {
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .skip_while(|arg| CONFIG_SCOPES.contains(arg))
        .collect();
    match words[..] {
        [key] if !key.starts_with('-') && key.contains('.') => true,
        [first, ..] => CONFIG_READS.contains(&first),
        [] => false,
    }
}

fn symbolic_ref_only_reads(args: &[String]) -> bool {
    let named = args
        .iter()
        .filter(|arg| !SYMBOLIC_REF_FLAGS.contains(&arg.as_str()));
    let named: Vec<&String> = named.collect();
    matches!(named[..], [one] if !one.starts_with('-'))
}
