use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{
    LEADING_KEYWORDS, SHELLS, Simple, Word, is_assignment, is_duration, is_number, pipelines,
    placeholder, program_of,
};

const WRAPPERS: [&str; 6] = ["timeout", "nohup", "env", "command", "exec", "nice"];
const OUTSIDE: &str = "<outside>";
const UNCLEAR_PATH: &str = "<path>";
const UNKNOWN_PROGRAM: &str = "<program>";
const UNKNOWN_FLAG: &str = "<flag>";
const QUOTED: &str = "<str>";
const ONLY_ASSIGNS: &str = "<assignment>";
const HIDDEN: &str = "<arg>";
const ENDS_THE_FLAGS: &str = "--";
const NUMBER: &str = "<n>";
const FLAG_VALUE: &str = "<v>";
const HEREDOC: &str = "<<EOF";
const STANDS_FOR: [(&str, &str); 10] = [
    (HEREDOC, "<<<'some text'"),
    (OUTSIDE, "/elsewhere"),
    (UNCLEAR_PATH, "a/path"),
    (UNKNOWN_PROGRAM, "some-program"),
    (UNKNOWN_FLAG, "--some-flag"),
    (QUOTED, "'some text'"),
    (ONLY_ASSIGNS, "NAME=value"),
    (HIDDEN, "word"),
    (NUMBER, "1"),
    (FLAG_VALUE, "value"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operands {
    Files,
    FilesAfterAPattern,
    FilesBeforeAnyFlag,
    AFileFirst,
    FilesAfterTwoDashes,
    NoFiles,
}

struct Known {
    program: &'static str,
    operands: Operands,
    flags_with_a_value: &'static str,
}

const fn known(
    program: &'static str,
    operands: Operands,
    flags_with_a_value: &'static str,
) -> Known {
    Known {
        program,
        operands,
        flags_with_a_value,
    }
}

const TAKES_FILES: [Known; 43] = [
    known(".", Operands::AFileFirst, ""),
    known("awk", Operands::FilesAfterAPattern, "Fvf"),
    known("bash", Operands::AFileFirst, ""),
    known("cat", Operands::Files, ""),
    known("cd", Operands::Files, ""),
    known("chmod", Operands::FilesAfterAPattern, ""),
    known("cmp", Operands::Files, "in"),
    known("cp", Operands::Files, "S"),
    known("diff", Operands::Files, "xILUCWF"),
    known("du", Operands::Files, "dBtX"),
    known("egrep", Operands::FilesAfterAPattern, "ABCmefdD"),
    known("fgrep", Operands::FilesAfterAPattern, "ABCmefdD"),
    known("file", Operands::Files, "Fme"),
    known("find", Operands::FilesBeforeAnyFlag, ""),
    known("gawk", Operands::FilesAfterAPattern, "Fvf"),
    known("git", Operands::FilesAfterTwoDashes, ""),
    known("grep", Operands::FilesAfterAPattern, "ABCmefdD"),
    known("head", Operands::Files, "nc"),
    known("less", Operands::Files, "pPxjbhoOktTyz"),
    known("ls", Operands::Files, "IwT"),
    known("mkdir", Operands::Files, "m"),
    known("mv", Operands::Files, "S"),
    known("nl", Operands::Files, "bdfhilnsvw"),
    known("node", Operands::AFileFirst, ""),
    known("perl", Operands::AFileFirst, ""),
    known("pushd", Operands::Files, ""),
    known("python", Operands::AFileFirst, ""),
    known("python3", Operands::AFileFirst, ""),
    known("rg", Operands::FilesAfterAPattern, "ABCmjMdgtTrfeE"),
    known("rm", Operands::Files, ""),
    known("rmdir", Operands::Files, ""),
    known("ruby", Operands::AFileFirst, ""),
    known("rustfmt", Operands::Files, ""),
    known("sed", Operands::FilesAfterAPattern, "efl"),
    known("sh", Operands::AFileFirst, ""),
    known("sort", Operands::Files, "ktST"),
    known("source", Operands::AFileFirst, ""),
    known("stat", Operands::Files, "cf"),
    known("tail", Operands::Files, "ncs"),
    known("tee", Operands::Files, ""),
    known("touch", Operands::Files, "dt"),
    known("wc", Operands::Files, ""),
    known("zsh", Operands::AFileFirst, ""),
];

const TAKES_NO_FILE_IT_CAN_TELL: [&str; 96] = [
    ":",
    "[",
    "[[",
    "basename",
    "break",
    "builtin",
    "bun",
    "cargo",
    "case",
    "chown",
    "claude",
    "clear",
    "codex",
    "column",
    "comm",
    "continue",
    "curl",
    "cut",
    "date",
    "declare",
    "df",
    "dirname",
    "docker",
    "done",
    "dpkg",
    "echo",
    "env",
    "esac",
    "eval",
    "exit",
    "export",
    "false",
    "fd",
    "fi",
    "for",
    "free",
    "function",
    "gh",
    "go",
    "gzip",
    "hostname",
    "id",
    "journalctl",
    "jq",
    "just",
    "kill",
    "ln",
    "local",
    "lsof",
    "make",
    "nix",
    "npm",
    "npx",
    "nproc",
    "paste",
    "pgrep",
    "pip",
    "pkill",
    "pnpm",
    "popd",
    "printf",
    "ps",
    "pwd",
    "read",
    "readlink",
    "realpath",
    "return",
    "rsync",
    "rustc",
    "rustup",
    "scp",
    "seq",
    "set",
    "shopt",
    "sleep",
    "sqlite3",
    "ssh",
    "sudo",
    "systemctl",
    "tar",
    "test",
    "tr",
    "trap",
    "tree",
    "true",
    "type",
    "uname",
    "uniq",
    "unset",
    "unzip",
    "uv",
    "wait",
    "wfactory",
    "wget",
    "which",
    "xargs",
];

const TASKS: &[&str] = &[
    "bench", "build", "check", "ci", "clean", "default", "dev", "fmt", "format", "install", "lint",
    "run", "start", "test",
];

const SUBCOMMANDS: [(&str, &[&str]); 16] = [
    (
        "git",
        &[
            "add",
            "apply",
            "bisect",
            "blame",
            "branch",
            "cat-file",
            "checkout",
            "cherry-pick",
            "clean",
            "clone",
            "commit",
            "config",
            "describe",
            "diff",
            "fetch",
            "for-each-ref",
            "grep",
            "init",
            "log",
            "ls-files",
            "ls-remote",
            "ls-tree",
            "merge",
            "merge-base",
            "mv",
            "pull",
            "push",
            "rebase",
            "reflog",
            "remote",
            "reset",
            "restore",
            "rev-list",
            "rev-parse",
            "revert",
            "rm",
            "show",
            "stash",
            "status",
            "switch",
            "tag",
            "worktree",
        ],
    ),
    (
        "cargo",
        &[
            "add", "bench", "build", "check", "clean", "clippy", "doc", "fetch", "fix", "fmt",
            "install", "metadata", "nextest", "remove", "run", "search", "test", "tree", "update",
            "xtask",
        ],
    ),
    (
        "gh",
        &[
            "api", "auth", "issue", "label", "pr", "release", "repo", "run", "search", "status",
            "workflow",
        ],
    ),
    ("bun", TASKS),
    ("just", TASKS),
    ("make", TASKS),
    ("npm", TASKS),
    ("pnpm", TASKS),
    (
        "docker",
        &[
            "build", "compose", "exec", "images", "logs", "ps", "pull", "run", "stop",
        ],
    ),
    (
        "go",
        &[
            "build", "fmt", "generate", "get", "mod", "run", "test", "vet",
        ],
    ),
    (
        "nix",
        &["build", "develop", "flake", "run", "search", "shell"],
    ),
    (
        "pip",
        &["download", "freeze", "install", "list", "show", "uninstall"],
    ),
    (
        "rustup",
        &[
            "component",
            "default",
            "run",
            "show",
            "target",
            "toolchain",
            "update",
        ],
    ),
    (
        "systemctl",
        &[
            "daemon-reload",
            "disable",
            "enable",
            "list-units",
            "restart",
            "show",
            "start",
            "status",
            "stop",
        ],
    ),
    (
        "uv",
        &[
            "add", "lock", "pip", "python", "remove", "run", "sync", "tool", "venv",
        ],
    ),
    (
        "wfactory",
        &[
            "friction", "job", "log", "news", "report", "spent", "status", "unit", "up",
        ],
    ),
];
const GIT_TAKES_FILES: [&str; 3] = ["add", "mv", "rm"];

const COMMON_FLAG_CLUSTERS: [&str; 47] = [
    "-Eq", "-al", "-am", "-aux", "-cE", "-czf", "-ef", "-eo", "-fd", "-fsS", "-fsSL", "-hE", "-iE",
    "-il", "-in", "-inE", "-la", "-lah", "-lc", "-lh", "-lha", "-ln", "-lrt", "-lt", "-ltr", "-nE",
    "-ne", "-ni", "-nr", "-nrE", "-oE", "-oP", "-ohE", "-qE", "-rE", "-rf", "-rh", "-ri", "-rin",
    "-rl", "-rn", "-rnE", "-rne", "-rni", "-sL", "-sS", "-xzf",
];
const COMMON_LONG_FLAGS: [&str; 232] = [
    "abbrev-ref",
    "abort",
    "absolute-git-dir",
    "after-context",
    "all",
    "all-features",
    "all-targets",
    "amend",
    "around",
    "author",
    "base",
    "before-context",
    "bench",
    "benches",
    "bin",
    "bins",
    "body",
    "body-file",
    "branch",
    "cached",
    "chdir",
    "check",
    "color",
    "compressed",
    "config",
    "contains",
    "context",
    "continue",
    "count",
    "create-dirs",
    "data",
    "data-raw",
    "delete",
    "depth",
    "dereference",
    "detach",
    "doc",
    "dry-run",
    "env",
    "env-file",
    "eval",
    "exact",
    "example",
    "examples",
    "exclude",
    "exclude-dir",
    "exit-code",
    "expression",
    "extended-regexp",
    "fail",
    "features",
    "ff-only",
    "field",
    "file",
    "files",
    "files-with-matches",
    "filter",
    "fixed-strings",
    "follow",
    "force",
    "force-with-lease",
    "format",
    "frozen",
    "frozen-lockfile",
    "full-index",
    "git-dir",
    "glob",
    "grep",
    "hard",
    "head",
    "header",
    "help",
    "hidden",
    "host",
    "human-readable",
    "iglob",
    "ignore-case",
    "ignore-submodules",
    "ignored",
    "in-place",
    "include",
    "include-ignored",
    "include-untracked",
    "insecure",
    "interactive",
    "invert-match",
    "is-ancestor",
    "job",
    "jobs",
    "jq",
    "json",
    "keep-going",
    "keep-index",
    "label",
    "lane",
    "lanes",
    "length",
    "lib",
    "limit",
    "line-number",
    "lines",
    "list",
    "location",
    "locked",
    "log-failed",
    "long",
    "manifest-path",
    "max-columns",
    "max-count",
    "max-depth",
    "max-time",
    "maxdepth",
    "merge",
    "message",
    "message-format",
    "method",
    "mixed",
    "multiline",
    "name",
    "name-only",
    "name-status",
    "no-capture",
    "no-color",
    "no-default-features",
    "no-deps",
    "no-edit",
    "no-fail-fast",
    "no-ff",
    "no-filename",
    "no-heading",
    "no-ignore",
    "no-legend",
    "no-merges",
    "no-pager",
    "no-rebase",
    "no-run",
    "no-track",
    "no-verify",
    "nocapture",
    "not",
    "null",
    "null-data",
    "number",
    "numstat",
    "offline",
    "oneline",
    "only-matching",
    "onto",
    "output",
    "output-dir",
    "package",
    "parents",
    "patch",
    "path",
    "pattern",
    "plain",
    "porcelain",
    "port",
    "pretty",
    "print",
    "print0",
    "profile",
    "project",
    "property",
    "prune",
    "quiet",
    "quit",
    "rebase",
    "recurse-submodules",
    "recursive",
    "reference",
    "regexp",
    "release",
    "reload",
    "replace",
    "repo",
    "request",
    "reverse",
    "rm",
    "script",
    "set-upstream",
    "short",
    "show-current",
    "show-error",
    "show-output",
    "show-toplevel",
    "silent",
    "since",
    "skip",
    "slurp",
    "soft",
    "sort",
    "squash",
    "staged",
    "start",
    "stat",
    "state",
    "stdin",
    "summary",
    "tags",
    "tail",
    "target",
    "target-dir",
    "test",
    "test-threads",
    "tests",
    "text",
    "timeout",
    "title",
    "topo-order",
    "track",
    "type",
    "type-not",
    "unified",
    "unit",
    "until",
    "untracked-files",
    "update",
    "user",
    "value",
    "verbose",
    "version",
    "volume",
    "wait",
    "watch",
    "web",
    "with-filename",
    "word-diff",
    "word-regexp",
    "work-tree",
    "workspace",
    "write",
];
const FIND_WORDS: [&str; 18] = [
    "-delete",
    "-empty",
    "-exec",
    "-iname",
    "-maxdepth",
    "-mindepth",
    "-mmin",
    "-mtime",
    "-name",
    "-newer",
    "-not",
    "-or",
    "-path",
    "-print",
    "-print0",
    "-prune",
    "-size",
    "-type",
];
const LOSES_THE_DIRECTORY: [&str; 6] = ["popd", "eval", "source", ".", "chdir", "trap"];
const CHANGES_DIRECTORY: [&str; 2] = ["cd", "pushd"];
const BUILTIN: &str = "builtin";
const FIND: &str = "find";
const GIT: &str = "git";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    InAFlag,
    InAFile,
    OnStdin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Letters {
    GiveTheScript,
    TakeTheNextWord,
    TakeNothingMore,
}

struct Interpreter {
    name: &'static str,
    gives_the_script: &'static str,
    takes_the_rest_of_its_word: &'static str,
    takes_the_next_word: &'static str,
    long_flags_giving_the_script: &'static [&'static str],
}

const fn interpreter(
    name: &'static str,
    gives_the_script: &'static str,
    takes_the_rest_of_its_word: &'static str,
    takes_the_next_word: &'static str,
    long_flags_giving_the_script: &'static [&'static str],
) -> Interpreter {
    Interpreter {
        name,
        gives_the_script,
        takes_the_rest_of_its_word,
        takes_the_next_word,
        long_flags_giving_the_script,
    }
}

const PYTHON: &str = "python";
const INTERPRETERS: [Interpreter; 10] = [
    interpreter("bash", "c", "", "oO", &[]),
    interpreter("bun", "ep", "r", "r", &["--eval", "--print"]),
    interpreter("dash", "c", "", "o", &[]),
    interpreter("node", "ep", "rC", "rC", &["--eval", "--print"]),
    interpreter("perl", "eE", "IMmFdDx", "I", &[]),
    interpreter("php", "rBRE", "dczSt", "dczSt", &["--run"]),
    interpreter(PYTHON, "c", "WXm", "WX", &[]),
    interpreter("ruby", "e", "rICEFTWKx", "rICE", &[]),
    interpreter("sh", "c", "", "o", &[]),
    interpreter("zsh", "c", "", "o", &[]),
];

impl Interpreter {
    fn script_in(&self, args: &[Word]) -> Script {
        let mut may_be_a_value = false;
        for word in args {
            let text = word.text.as_str();
            let is_a_value = std::mem::take(&mut may_be_a_value);
            if text == "-" {
                return Script::OnStdin;
            }
            if text.starts_with("--") {
                let name = text.split('=').next().unwrap_or(text);
                if self.long_flags_giving_the_script.contains(&name) {
                    return Script::InAFlag;
                }
                may_be_a_value = !text.contains('=');
            } else if text.starts_with(['-', '+']) {
                match self.letters(&text[1..]) {
                    Letters::GiveTheScript => return Script::InAFlag,
                    Letters::TakeTheNextWord => may_be_a_value = true,
                    Letters::TakeNothingMore => {}
                }
            } else if !is_a_value {
                return Script::InAFile;
            }
        }
        Script::OnStdin
    }

    fn letters(&self, letters: &str) -> Letters {
        for (at, letter) in letters.char_indices() {
            if self.gives_the_script.contains(letter) {
                return Letters::GiveTheScript;
            }
            let is_last = at + letter.len_utf8() == letters.len();
            if is_last && self.takes_the_next_word.contains(letter) {
                return Letters::TakeTheNextWord;
            }
            if !letter.is_ascii_alphanumeric() || self.takes_the_rest_of_its_word.contains(letter) {
                break;
            }
        }
        Letters::TakeNothingMore
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    directory: PathBuf,
    may_climb: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Location {
    Inside(String),
    Outside,
}

#[derive(Debug, Clone)]
pub struct PublicShell {
    work_tree: Option<PathBuf>,
    known_files: Option<Arc<BTreeSet<String>>>,
    starts_in_work_tree: bool,
    moved_to: Option<PathBuf>,
    paths_shown: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicCommand {
    pub text: String,
    pub paths: BTreeSet<String>,
}

pub(crate) fn normal(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                found.pop();
            }
            other => found.push(other),
        }
    }
    found
}

impl PublicCommand {
    pub fn as_a_command(&self) -> String {
        STANDS_FOR
            .iter()
            .fold(self.text.clone(), |text, (hidden, word)| {
                text.replace(hidden, word)
            })
    }
}

fn climbs(path: &Path) -> bool {
    path.components()
        .any(|component| component == Component::ParentDir)
}

fn is_plain(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_alphanumeric() || "_-./+@*?[]".contains(c))
}

fn names_a_program_by_its_path(text: &str) -> bool {
    text.starts_with(['/', '~']) || text.starts_with("./") || text.starts_with("../")
}

fn names_a_place_by_itself(text: &str) -> bool {
    text.starts_with(['/', '~']) || text == ".." || text.starts_with("../")
}

fn is_flag(word: &Word) -> bool {
    !word.quoted && word.text.starts_with('-') && word.text.len() > 1 && !is_number(&word.text)
}

fn known_program(name: &str) -> Option<&'static Known> {
    TAKES_FILES.iter().find(|known| known.program == name)
}

fn is_subcommand_of(program: &str, word: &Word) -> bool {
    !word.quoted
        && SUBCOMMANDS
            .iter()
            .any(|(known, names)| *known == program && names.contains(&word.text.as_str()))
}

fn gives_the_pattern(flag: &str) -> bool {
    let name = flag.split('=').next().unwrap_or(flag);
    flag.starts_with("-e")
        || flag.starts_with("-f")
        || matches!(name, "--regexp" | "--file" | "--files" | "--expression")
        || (COMMON_FLAG_CLUSTERS.contains(&flag) && flag.ends_with(['e', 'f']))
}

fn takes_the_next_word(flag: &str, flags_with_a_value: &str) -> bool {
    if flag == "--" {
        return false;
    }
    match flag.strip_prefix("--") {
        Some(name) => !name.contains('='),
        None => {
            flag.chars().skip(1).all(|c| c.is_ascii_alphabetic())
                && flag.ends_with(|last| flags_with_a_value.contains(last))
        }
    }
}

fn interpreter_of(program: &str) -> Option<&'static Interpreter> {
    let is_a_python = program
        .strip_prefix(PYTHON)
        .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'));
    let name = match program {
        "nodejs" => "node",
        _ if is_a_python => PYTHON,
        program => program,
    };
    INTERPRETERS
        .iter()
        .find(|interpreter| interpreter.name == name)
}

fn runs_a_script_of_its_own(program: &Word, args: &[Word], simple: &Simple) -> Option<String> {
    let name = program_of(program);
    let interpreter = interpreter_of(&name)?;
    let given_on_stdin = simple.heredoc.is_some() || simple.here_string.is_some();
    let is_a_shell = SHELLS.contains(&interpreter.name);
    let given_inline = match interpreter.script_in(args) {
        Script::InAFlag => true,
        Script::OnStdin => given_on_stdin,
        Script::InAFile => given_on_stdin && is_a_shell,
    };
    given_inline.then(|| String::from(interpreter.name))
}

fn hidden(word: &Word) -> String {
    if is_flag(word) {
        String::from(HIDDEN)
    } else {
        placeholder(word)
    }
}

fn redirect_shown(op: &str) -> &str {
    let descriptors = op.chars().filter(char::is_ascii_digit).count();
    if descriptors > 2 {
        op.trim_matches(|c: char| c.is_ascii_digit())
    } else {
        op
    }
}

fn push(parts: &mut Vec<String>, next: String) {
    if !(next.starts_with('<') && parts.last() == Some(&next)) {
        parts.push(next);
    }
}

impl PublicShell {
    pub fn starting_in(work_tree: &Path) -> PublicShell {
        PublicShell {
            starts_in_work_tree: true,
            ..Self::starting_anywhere(Some(work_tree))
        }
    }

    pub(crate) fn showing_only_files(
        work_tree: &Path,
        folder: &Path,
        files: Arc<BTreeSet<String>>,
    ) -> PublicShell {
        PublicShell {
            known_files: Some(files),
            moved_to: Some(folder.to_owned()),
            ..Self::starting_in(work_tree)
        }
    }

    pub fn starting_anywhere(work_tree: Option<&Path>) -> PublicShell {
        PublicShell {
            work_tree: work_tree.filter(|tree| tree.is_absolute()).map(normal),
            known_files: None,
            starts_in_work_tree: false,
            moved_to: None,
            paths_shown: BTreeSet::new(),
        }
    }

    pub fn path(&self, path: &str) -> String {
        self.path_inside(path)
            .unwrap_or_else(|| String::from(OUTSIDE))
    }

    pub fn path_inside(&self, path: &str) -> Option<String> {
        match self.locate(path, self.start(true).as_ref()) {
            Location::Inside(relative) if !relative.contains(char::is_control) => Some(relative),
            _ => None,
        }
    }

    pub fn command_with_its_paths(&mut self, command: &str) -> PublicCommand {
        self.paths_shown.clear();
        PublicCommand {
            text: self.command(command),
            paths: std::mem::take(&mut self.paths_shown),
        }
    }

    pub fn command(&mut self, command: &str) -> String {
        let has_a_subshell = command.contains('(');
        let mut place = self.start(!has_a_subshell);
        let mut shown = Vec::new();
        let found = pipelines(command);
        for pipeline in &found {
            let commands: Vec<String> = pipeline
                .commands
                .iter()
                .map(|simple| self.simple(simple, place.as_ref()))
                .collect();
            shown.push(commands.join(" | "));
            if let [only] = pipeline.commands.as_slice() {
                place = self.after(only, place, !has_a_subshell);
            }
        }
        if self.starts_in_work_tree && !has_a_subshell {
            self.moved_to = place.map(|place| place.directory);
        }
        shown.join("; ")
    }

    fn start(&self, may_climb: bool) -> Option<Place> {
        let work_tree = self
            .work_tree
            .as_ref()
            .filter(|_| self.starts_in_work_tree)?;
        Some(Place {
            directory: self.moved_to.as_ref().unwrap_or(work_tree).clone(),
            may_climb: may_climb && (self.moved_to.is_none() || self.known_files.is_some()),
        })
    }

    fn locate(&self, path: &str, from: Option<&Place>) -> Location {
        self.resolve(path, from)
            .and_then(|at| {
                let inside = at.strip_prefix(self.work_tree.as_ref()?).ok()?;
                let relative = inside.to_str()?;
                if self
                    .known_files
                    .as_ref()
                    .is_some_and(|files| !files.contains(relative))
                {
                    return None;
                }
                Some(if relative.is_empty() { "." } else { relative }.to_owned())
            })
            .map_or(Location::Outside, Location::Inside)
    }

    fn resolve(&self, path: &str, from: Option<&Place>) -> Option<PathBuf> {
        if path.starts_with('~') {
            return None;
        }
        let written = Path::new(path);
        if written.is_absolute() {
            return Some(normal(written));
        }
        let from = from.filter(|from| from.may_climb || !climbs(written))?;
        Some(normal(&from.directory.join(written)))
    }

    fn showing(&mut self, path: String) -> String {
        self.paths_shown.insert(path.clone());
        path
    }

    fn operand(&mut self, word: &Word, from: Option<&Place>) -> String {
        match self.locate(&word.text, from) {
            Location::Outside => String::from(OUTSIDE),
            Location::Inside(relative) if is_plain(&relative) => self.showing(relative),
            Location::Inside(_) => String::from(UNCLEAR_PATH),
        }
    }

    fn after(&mut self, simple: &Simple, place: Option<Place>, sure: bool) -> Option<Place> {
        let (_, words) = self.before_the_program(simple, place.as_ref());
        let Some((program, args)) = words.split_first() else {
            return place;
        };
        let is_data = program.is_data;
        let program = program.text.as_str();
        let changes_directory = CHANGES_DIRECTORY.contains(&program);
        if LOSES_THE_DIRECTORY.contains(&program) || (changes_directory && is_data) {
            return None;
        }
        if !changes_directory {
            return place;
        }
        let target = args.iter().find(|word| !is_flag(word))?;
        let unclear = target.text.contains(['$', '`', '{', '*', '?'])
            || target.text.starts_with(['-', '+'])
            || target.text.is_empty();
        if unclear {
            return None;
        }
        let directory = self.resolve(&target.text, place.as_ref())?;
        let may_climb = if Path::new(&target.text).is_absolute() {
            sure
        } else {
            place.is_some_and(|place| place.may_climb)
        };
        directory
            .starts_with(self.work_tree.as_ref()?)
            .then_some(Place {
                directory,
                may_climb,
            })
    }

    fn before_the_program<'a>(
        &mut self,
        simple: &'a Simple,
        place: Option<&Place>,
    ) -> (Vec<String>, &'a [Word]) {
        let mut shown = Vec::new();
        let mut words = simple.words.as_slice();
        while let Some((first, rest)) = words.split_first() {
            if is_assignment(first) {
                words = rest;
                continue;
            }
            let text = first.text.as_str();
            if first.quoted
                || !(LEADING_KEYWORDS.contains(&text)
                    || WRAPPERS.contains(&text)
                    || text == BUILTIN)
            {
                break;
            }
            shown.push(first.text.clone());
            words = rest;
            if LEADING_KEYWORDS.contains(&text) {
                continue;
            }
            while let Some((its_own, rest)) = words.split_first()
                && (is_flag(its_own) || is_duration(&its_own.text))
            {
                let next = if is_flag(its_own) {
                    self.flag(its_own, None, place)
                } else {
                    String::from(NUMBER)
                };
                push(&mut shown, next);
                words = rest;
            }
        }
        (shown, words)
    }

    fn simple(&mut self, simple: &Simple, place: Option<&Place>) -> String {
        if simple.words.first().is_some_and(|word| word.is_data) {
            let mut parts = Vec::new();
            for word in &simple.words {
                push(&mut parts, hidden(word));
            }
            self.redirects(simple, place, &mut parts);
            return parts.join(" ");
        }
        let (mut parts, words) = self.before_the_program(simple, place);
        let started_elsewhere = simple
            .words
            .iter()
            .take(simple.words.len() - words.len())
            .any(|word| word.text.starts_with("-C") || word.text.starts_with("--chdir"));
        let place = place.filter(|_| !started_elsewhere);
        let Some((program, args)) = words.split_first() else {
            if parts.is_empty() {
                parts.push(String::from(ONLY_ASSIGNS));
            }
            self.redirects(simple, place, &mut parts);
            return parts.join(" ");
        };
        if let Some(interpreter) = runs_a_script_of_its_own(program, args, simple) {
            parts.push(interpreter);
            return parts.join(" ");
        }
        parts.push(self.program(program, place));
        self.arguments(program, args, place, &mut parts);
        if simple.heredoc.is_some() {
            parts.push(String::from(HEREDOC));
        }
        if simple.here_string.is_some() {
            parts.push(format!("<<<{QUOTED}"));
        }
        self.redirects(simple, place, &mut parts);
        parts.join(" ")
    }

    fn redirects(&mut self, simple: &Simple, place: Option<&Place>, parts: &mut Vec<String>) {
        for (op, target) in &simple.redirects {
            let target = match target {
                Some(word) if word.quoted => String::from(QUOTED),
                Some(word) if word.is_data => String::from(UNCLEAR_PATH),
                Some(word) => self.operand(word, place),
                None => String::new(),
            };
            parts.push(format!("{}{target}", redirect_shown(op)));
        }
    }

    fn program(&mut self, word: &Word, place: Option<&Place>) -> String {
        let text = word.text.as_str();
        if word.quoted {
            String::from(QUOTED)
        } else if known_program(text).is_some() || TAKES_NO_FILE_IT_CAN_TELL.contains(&text) {
            text.to_owned()
        } else if names_a_program_by_its_path(text)
            || (self.known_files.is_some() && text.contains('/'))
        {
            match self.locate(text, place) {
                Location::Inside(relative) if is_plain(&relative) => self.showing(relative),
                Location::Inside(_) => String::from(UNKNOWN_PROGRAM),
                Location::Outside => String::from(OUTSIDE),
            }
        } else {
            String::from(UNKNOWN_PROGRAM)
        }
    }

    fn arguments(
        &mut self,
        program: &Word,
        args: &[Word],
        place: Option<&Place>,
        parts: &mut Vec<String>,
    ) {
        let name = if program.quoted { "" } else { &program.text };
        let known = known_program(name);
        let mut operands = known.map_or(Operands::NoFiles, |known| known.operands);
        let flags_with_a_value = known.map_or("", |known| known.flags_with_a_value);
        let mut args = args;
        match args.split_first() {
            Some((subcommand, rest)) if is_subcommand_of(name, subcommand) => {
                if name == GIT && GIT_TAKES_FILES.contains(&subcommand.text.as_str()) {
                    operands = Operands::Files;
                }
                parts.push(subcommand.text.clone());
                args = rest;
            }
            _ if name == GIT => operands = Operands::NoFiles,
            _ => {}
        }
        let pattern_in_a_flag = args
            .iter()
            .take_while(|word| known.is_none() || word.text != ENDS_THE_FLAGS)
            .any(|word| is_flag(word) && gives_the_pattern(&word.text));
        let mut before = 0;
        let mut seen_a_flag = false;
        let mut after_two_dashes = false;
        let mut is_a_flag_value = false;
        for word in args {
            let is_an_operand = after_two_dashes && known.is_some();
            if is_flag(word) && !is_an_operand {
                seen_a_flag = true;
                after_two_dashes |= word.text == ENDS_THE_FLAGS;
                is_a_flag_value = takes_the_next_word(&word.text, flags_with_a_value);
                push(parts, self.flag(word, known, place));
                continue;
            }
            let a_flag_took_it = std::mem::take(&mut is_a_flag_value);
            let names_a_file = !a_flag_took_it
                && match operands {
                    Operands::Files => true,
                    Operands::FilesAfterAPattern => pattern_in_a_flag || before > 0,
                    Operands::FilesBeforeAnyFlag => !seen_a_flag,
                    Operands::AFileFirst => !seen_a_flag && before == 0,
                    Operands::FilesAfterTwoDashes => after_two_dashes,
                    Operands::NoFiles => false,
                };
            if !a_flag_took_it && !word.text.is_empty() {
                before += 1;
            }
            let shown = if word.quoted {
                String::from(QUOTED)
            } else if word.is_data || is_flag(word) {
                hidden(word)
            } else if names_a_place_by_itself(&word.text)
                || (names_a_file && !is_number(&word.text))
            {
                self.operand(word, place)
            } else {
                placeholder(word)
            };
            push(parts, shown);
        }
    }

    fn flag(&mut self, word: &Word, known: Option<&Known>, place: Option<&Place>) -> String {
        let text = word.text.as_str();
        if text == ENDS_THE_FLAGS {
            return text.to_owned();
        }
        if let Some(long) = text.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let name = if COMMON_LONG_FLAGS.contains(&name) {
                format!("--{name}")
            } else {
                String::from(UNKNOWN_FLAG)
            };
            return match value {
                Some(value) if names_a_place_by_itself(value) => {
                    let value = Word {
                        text: value.to_owned(),
                        ..Word::default()
                    };
                    format!("{name}={}", self.operand(&value, place))
                }
                Some(_) => format!("{name}=<v>"),
                None => name,
            };
        }
        let is_a_word_of_find = known.is_some_and(|known| known.program == FIND);
        let mut chars = text.chars().skip(1);
        match (chars.next(), chars.next()) {
            _ if COMMON_FLAG_CLUSTERS.contains(&text)
                || (is_a_word_of_find && FIND_WORDS.contains(&text)) =>
            {
                text.to_owned()
            }
            (Some(letter), None) if letter.is_ascii_alphanumeric() => text.to_owned(),
            (Some(letter), Some(_)) if letter.is_ascii_alphanumeric() => format!("-{letter}<v>"),
            _ => String::from(UNKNOWN_FLAG),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::PublicShell;

    fn shown(command: &str) -> String {
        PublicShell::starting_in(Path::new("/w/t1")).command(command)
    }

    #[test]
    fn a_path_in_the_work_tree_reads_relative_to_it_and_every_other_one_as_outside() {
        for (command, public) in [
            ("cat /w/t1/src/a.rs", "cat src/a.rs"),
            ("cat src/a.rs ./src/b.rs", "cat src/a.rs src/b.rs"),
            ("cat /home/someone/notes.md", "cat <outside>"),
            ("cat ~/notes.md ../t2/src/a.rs", "cat <outside>"),
            ("cat /w/t1/../t2/src/a.rs", "cat <outside>"),
            ("cat /w/t10/src/a.rs", "cat <outside>"),
            ("ls -la crates", "ls -la crates"),
            ("cd /w/t1 && wc -l src/a.rs", "cd .; wc -l src/a.rs"),
            (
                "find crates -name acme -type f",
                "find crates -name <arg> -type <arg>",
            ),
            ("git diff -- src/a.rs", "git diff -- src/a.rs"),
            (
                "git -C /elsewhere/acme diff -- src/a.rs",
                "git -C <outside> <arg> -- <path>",
            ),
            (
                "env -C /elsewhere cat src/acme.rs",
                "env -C <outside> <arg> <path>",
            ),
            (
                "timeout 60 cat src/a.rs > out.log 2>&1",
                "timeout <n> cat src/a.rs >out.log 2>&1",
            ),
            (
                "cargo test --manifest-path=/w/t1/Cargo.toml",
                "cargo test --manifest-path=Cargo.toml",
            ),
            (
                "cargo test --manifest-path=/elsewhere/Cargo.toml",
                "cargo test --manifest-path=<outside>",
            ),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn the_paths_given_with_a_command_are_those_its_public_form_shows() {
        for (command, paths) in [
            (
                "cat /w/t1/src/a.rs src/b.rs ~/acme.md | grep -n src/acme.rs crates",
                vec!["crates", "src/a.rs", "src/b.rs"],
            ),
            (
                "./scripts/run --at=/w/t1/a.toml src/acme.rs > out.log",
                vec!["a.toml", "out.log", "scripts/run"],
            ),
            ("cargo test 'src/acme.rs' /elsewhere/acme", vec![]),
        ] {
            let mut shell = PublicShell::starting_in(Path::new("/w/t1"));
            shell.command("cat src/acme.rs");
            let public = shell.command_with_its_paths(command);
            assert_eq!(Vec::from_iter(&public.paths), paths, "{command}");
            assert_eq!(public.text, shown(command));
        }
    }

    #[test]
    fn a_public_form_reads_as_a_command_again_with_a_word_for_each_one_hidden() {
        for (command, public) in [
            (
                "git commit -m 'acme' --no-verify > /elsewhere/acme.log",
                "git commit -m 'some text' --no-verify >/elsewhere",
            ),
            (
                "acme-deploy --acme=1 -uacme 7; cat <<'X'\nacme\nX",
                "some-program --some-flag=value -uvalue 1; cat <<<'some text'",
            ),
        ] {
            let shown =
                PublicShell::starting_in(Path::new("/w/t1")).command_with_its_paths(command);
            assert_eq!(shown.as_a_command(), public, "{command}");
        }
    }

    #[test]
    fn a_word_is_shown_only_when_it_is_known_to_be_public() {
        for (command, public) in [
            (
                "curl -s -H 'Authorization: Bearer acme' https://acme.test/x",
                "curl -s -H <str> <path>",
            ),
            (
                "curl -uacme:acme --acme1=2 -o- x",
                "curl -u<v> <flag>=<v> -o<v> <arg>",
            ),
            ("ssh acme uptime", "ssh <arg>"),
            ("/opt/acme/run --all", "<outside> --all"),
            ("acme-deploy production", "<program> <arg>"),
            ("'acme tool' x", "<str> <arg>"),
            ("HOSTS=(acme other)", "<assignment>; <arg>"),
            ("TOKEN=acme cargo test", "cargo test"),
            ("just acme-release", "just <arg>"),
            ("scripts/acme/run", "<program>"),
            ("./scripts/run src/a.py", "scripts/run <path>"),
            ("/w/t1/scripts/run", "scripts/run"),
            (
                "cargo test --quillon-ledger x -- --quillon=1 --nocapture",
                "cargo test <flag> <arg> -- <flag>=<v> --nocapture",
            ),
            ("gh repo clone acme/widgets", "gh repo <arg> <path>"),
            (
                "grep -rn acme src | head -n 5",
                "grep -rn <arg> src | head -n <n>",
            ),
            ("grep -rne acme src", "grep -rne <arg> src"),
            (
                "rg --replace acme acme/x src",
                "rg --replace <arg> <path> src",
            ),
            (
                "sed -i '' s/acme/x/ src/a.rs",
                "sed -i <str> <path> src/a.rs",
            ),
            ("cat 'src/acme.rs' $ACME/x", "cat <str> <path>"),
            ("cat src/a.rs,/home/acme", "cat <path>"),
            ("echo 5550100>out", "echo >out"),
            ("echo x >-acme$x", "echo <arg> ><path>"),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn a_script_given_inline_shows_only_what_runs_it() {
        for (command, public) in [
            ("python3 -c 'print(\"acme\")' acme", "python"),
            ("python3 - <<'EOF' > /tmp/acme\nacme\nEOF", "python"),
            ("bash -lc 'cat acme'", "bash"),
            ("bash -euo pipefail -c 'cat acme'", "bash"),
            ("bash --rcfile acme +x -c 'cat acme'", "bash"),
            ("sh <<EOF\ncat acme\nEOF", "sh"),
            ("sh -s acme <<EOF\ncat acme\nEOF", "sh"),
            ("perl -ne 'print' src/a.py", "perl"),
            ("perl -pe 's/a/b/' f", "perl"),
            ("perl -i.bak -0777 -pe 's/a/b/' f", "perl"),
            ("perl -Mstrict -I lib -lane 'print' f", "perl"),
            ("perl -pi -e'acme()' f", "perl"),
            ("ruby -rjson -ne 'acme' f", "ruby"),
            ("python3 -uc 'acme()'", "python"),
            ("python3.12 -W ignore -Bc 'acme()'", "python"),
            ("python3 -W ignore - <<EOF\nacme\nEOF", "python"),
            ("node -pe 'acme()'", "node"),
            ("node --import tsx --eval='acme()'", "node"),
            ("php -d x=1 -r 'acme();'", "php"),
            ("cat src/a.rs | node -e 'acme()'", "cat src/a.rs | node"),
            (
                "if python3 -c acme; then echo acme; fi",
                "if python; then echo <arg>; fi",
            ),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn a_script_in_a_file_shows_the_file_whatever_flags_the_script_takes() {
        for (command, public) in [
            ("python3 src/a.py -c acme", "python3 src/a.py -c <arg>"),
            ("python3 -m pytest -vc acme", "python3 -m <arg> -v<v> <arg>"),
            ("perl src/a.pl -ne acme", "perl src/a.pl -ne <arg>"),
            ("perl -MList::Util src/a.pl", "perl -M<v> <path>"),
            ("bash src/a.sh -c", "bash src/a.sh -c"),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn a_word_of_an_array_a_pattern_or_a_test_is_no_program_and_no_path() {
        for (command, public) in [
            ("repos=(acme/widgets acme/gadgets)", "<assignment>; <path>"),
            (
                "repos=(\n  acme/widgets\n  acme/gadgets\n)\ncat src/a.rs",
                "<assignment>; <path>; <path>; cat src/a.rs",
            ),
            (
                "declare -a repos=(cat acme/widgets --acme)",
                "declare -a <arg>; <arg> <path> <arg>",
            ),
            ("repos+=(cat acme/widgets)", "<arg>; <arg> <path>"),
            (
                "case $r in x) ls src;; acme/widgets) ls;; acme/a|acme/b) ls;; esac",
                "case <path> <arg>; ls src; <program>; ls; <program> | <program>; ls; esac",
            ),
            (
                "case $r in\n  acme/widgets)\n    ls src ;;\nesac",
                "case <path> <arg>; <program>; ls src; esac",
            ),
            (
                "[[ $r =~ ^(acme/widgets|cat acme/x)$ ]] && ls src",
                "[[ <path> <arg>; <path> | <arg> <path>; <path> <arg>; ls src",
            ),
            (
                "if [[ -n $r && $r > acme/widgets ]]; then ls src; fi",
                "if [[ -n <path>; <path> <arg> ><path>; then ls src; fi",
            ),
            ("(( acme > quillon )); ls src", "<arg> ><path>; ls src"),
            (
                "ls src/@(acme|cat acme/x)",
                "ls <path>; <arg> | <arg> <path>",
            ),
            ("(ls src; cat src/a.rs)", "ls src; cat src/a.rs"),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn a_word_after_two_dashes_is_an_operand_however_it_starts() {
        for (command, public) in [
            ("grep -rn -- --quillon-ledger src", "grep -rn -- <arg> src"),
            (
                "grep -rn -- -e acme/widgets",
                "grep -rn -- <arg> acme/widgets",
            ),
            ("rg -- -quillon src", "rg -- <arg> src"),
            ("cat -- --quillon src/a.rs", "cat -- <arg> src/a.rs"),
            (
                "git diff --stat -- --quillon src/a.rs",
                "git diff --stat -- <arg> src/a.rs",
            ),
            ("grep -e -- --quillon src", "grep -e -- <arg> src"),
        ] {
            assert_eq!(shown(command), public, "{command}");
        }
    }

    #[test]
    fn a_relative_path_is_outside_once_the_shell_may_have_left_the_work_tree() {
        for command in [
            "cd /elsewhere && cat src/acme.rs",
            "cd .. && cat src/acme.rs",
            "cd \"$ACME\"; cat src/acme.rs",
            "cd ~/acme; cat src/acme.rs",
            "builtin cd /elsewhere; cat src/acme.rs",
            "X=1 cd /elsewhere; cat src/acme.rs",
            "cd src; popd; cat src/acme.rs",
            "eval \"cd /elsewhere\"; cat src/acme.rs",
            "(cd src/deep; ls); cat ../../acme",
        ] {
            let shown = shown(command);
            assert!(shown.ends_with("cat <outside>"), "{command}: {shown}");
        }
        assert_eq!(
            shown("cd src && cat a.rs ../README.md"),
            "cd src; cat src/a.rs README.md"
        );
    }

    #[test]
    fn a_later_call_starts_where_the_last_one_ended_unless_that_was_outside() {
        let mut shell = PublicShell::starting_in(Path::new("/w/t1"));
        shell.command("cd src");
        assert_eq!(shell.command("cat a.rs"), "cat src/a.rs");
        assert_eq!(shell.command("cat ../acme"), "cat <outside>");
        shell.command("cd /elsewhere");
        assert_eq!(shell.command("cat a.rs"), "cat a.rs");
    }

    #[test]
    fn a_session_that_may_start_anywhere_shows_a_relative_path_only_after_it_enters_the_tree() {
        let tree = Path::new("/w/t1");
        let mut shell = PublicShell::starting_anywhere(Some(tree));
        assert_eq!(shell.command("cat src/acme.rs"), "cat <outside>");
        assert_eq!(
            shell.command("cd /w/t1/src && cat a.rs"),
            "cd src; cat src/a.rs"
        );
        assert_eq!(shell.command("cat acme.rs"), "cat <outside>");
        assert_eq!(shell.path("src/acme.rs"), "<outside>");
        assert_eq!(shell.path("/w/t1/src/a b.rs"), "src/a b.rs");
        let mut nowhere = PublicShell::starting_anywhere(None);
        assert_eq!(nowhere.command("cat /w/t1/src/a.rs"), "cat <outside>");
    }

    #[test]
    fn an_escaped_quote_in_a_dollar_quoted_word_does_not_end_it() {
        assert_eq!(
            shown(r"cat $'acme\' --acme src/acme.rs' src/a.rs"),
            "cat <str> src/a.rs"
        );
        assert_eq!(shown(r"cat $(echo $'acme\"), "cat <path>");
    }

    #[test]
    fn a_program_is_listed_once() {
        let mut programs: Vec<&str> = super::TAKES_FILES
            .iter()
            .map(|known| known.program)
            .chain(super::TAKES_NO_FILE_IT_CAN_TELL)
            .collect();
        let all = programs.len();
        programs.sort_unstable();
        programs.dedup();
        assert_eq!(programs.len(), all);
    }
}
