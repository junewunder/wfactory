use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use wf::report::shell::{
    Pipeline, Ran, RanIn, Scope, WHERE_THE_CHECKOUT_BEGINS, in_the_checkout_around, pipelines,
};

use crate::patterns::{READ_AS_A_PATTERN, matching};
use crate::switch_off::searched_by_find;

const ENDS_THE_FLAGS: &str = "--";
const FILLED_IN_LATER: &str = "{}";
const RUN_BY_THE_SHELL: [&str; 2] = ["$(", "`"];
const EVERYTHING_IN_IT: &str = "*";
const HOME: &str = "HOME";
const FOLDER_OF_THE_SHELL: &str = "PWD";
const SET_ANYTHING: [&str; 3] = [".", "source", "eval"];
const SET_WHAT_THEY_NAME: [&str; 2] = ["printf", "getopts"];
const SET_BY_THE_SHELL_OR_THE_APP: [&str; 24] = [
    "OLDPWD",
    "TMPDIR",
    "RANDOM",
    "SRANDOM",
    "UID",
    "EUID",
    "GROUPS",
    "PPID",
    "SECONDS",
    "LINENO",
    "HOSTNAME",
    "HOST",
    "HOSTTYPE",
    "OSTYPE",
    "MACHTYPE",
    "SHLVL",
    "REPLY",
    "IFS",
    "OPTARG",
    "OPTIND",
    "PIPESTATUS",
    "EPOCHSECONDS",
    "EPOCHREALTIME",
    "FUNCNAME",
];
const SET_BY_THE_SHELL_OR_THE_APP_BEGIN: [&str; 3] = ["BASH", "ZSH", "CLAUDE"];
const DELETES: &str = "-delete";
const LETS_EVERYTHING_THROUGH: [&str; 10] = [
    "-depth",
    "-d",
    "-xdev",
    "-mount",
    "-noleaf",
    "-print",
    "-print0",
    "-follow",
    "-true",
    "-ignore_readdir_race",
];
const LETS_NEARLY_EVERYTHING_THROUGH: [&str; 3] = ["-mindepth", "-maxdepth", "-type"];
const RSYNC_LETTERS_WITH_A_VALUE: &str = "efBTM";
const RSYNC_OPTIONS_WITH_A_VALUE: [&str; 45] = [
    "--address",
    "--backup-dir",
    "--block-size",
    "--bwlimit",
    "--checksum-choice",
    "--checksum-seed",
    "--chmod",
    "--chown",
    "--compare-dest",
    "--compress-choice",
    "--compress-level",
    "--contimeout",
    "--copy-as",
    "--copy-dest",
    "--debug",
    "--early-input",
    "--exclude",
    "--exclude-from",
    "--files-from",
    "--filter",
    "--groupmap",
    "--iconv",
    "--include",
    "--include-from",
    "--info",
    "--link-dest",
    "--log-file",
    "--log-file-format",
    "--max-alloc",
    "--max-delete",
    "--max-size",
    "--min-size",
    "--modify-window",
    "--out-format",
    "--partial-dir",
    "--password-file",
    "--port",
    "--remote-option",
    "--rsh",
    "--rsync-path",
    "--skip-compress",
    "--suffix",
    "--temp-dir",
    "--timeout",
    "--usermap",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Path { path: PathBuf, follows_a_link: bool },
    BeginsWithAnUnsetVariable { variable: String, comes_out: String },
}

#[derive(Debug, PartialEq, Eq)]
struct Word {
    text: String,
    follows_a_link: bool,
    is_only_a_part: bool,
}

pub type Environment<'a> = &'a dyn Fn(&str) -> Option<String>;

pub struct Shell<'a> {
    environment: Environment<'a>,
    set: BTreeSet<String>,
    may_set_anything: bool,
    command: &'a str,
}

enum Value {
    Known(String),
    Unset,
    Unknown,
}

enum Expanded {
    To(String),
    BeginsWithUnset { variable: String, comes_out: String },
    Unknown,
}

impl Target {
    pub fn may_be_held(&self, folder: &Path) -> bool {
        match self {
            Target::BeginsWithAnUnsetVariable { .. } => true,
            Target::Path { path, .. } => {
                let path = without_dots(path);
                folder.starts_with(&path) || !path.starts_with(folder) || path.ends_with(".git")
            }
        }
    }
}

fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

pub fn targets(command: &str, ran: &[RanIn], environment: Environment<'_>) -> Vec<Target> {
    let removed: Vec<(&RanIn, Vec<Word>)> = ran
        .iter()
        .map(|found| (found, removed_by(&found.ran)))
        .filter(|(_, words)| !words.is_empty())
        .collect();
    if removed.is_empty() {
        return Vec::new();
    }
    let shell = Shell::that_runs(command, ran, environment);
    let mut targets = Vec::new();
    for (found, words) in removed {
        for word in words {
            for target in shell.leads_to(&word, found) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
    }
    targets
}

fn removed_by(ran: &Ran) -> Vec<Word> {
    let is_filled_in_when_it_runs = |arg: &String| {
        RUN_BY_THE_SHELL
            .iter()
            .any(|by_the_shell| arg.contains(by_the_shell))
    };
    let args = if ran.args.iter().any(is_filled_in_when_it_runs) {
        &ran.args
    } else {
        &ran.args_as_sh_splits_them
    };
    match ran.program.as_str() {
        "rm" => removed_by_rm(args),
        "find" => removed_by_find(args),
        "rsync" => removed_by_rsync(args),
        _ => Vec::new(),
    }
}

fn removed_by_rm(args: &[String]) -> Vec<Word> {
    let end = args.iter().position(|arg| arg == ENDS_THE_FLAGS);
    let (before, after) = args.split_at(end.unwrap_or(args.len()));
    let (flags, operands): (Vec<&String>, Vec<&String>) = before
        .iter()
        .partition(|arg| arg.starts_with('-') && arg.len() > 1);
    let is_recursive = flags.iter().any(|flag| match flag.strip_prefix("--") {
        Some(long) => long.starts_with("rec") && "recursive".starts_with(long),
        None => flag.contains(['r', 'R']),
    });
    if !is_recursive {
        return Vec::new();
    }
    operands
        .into_iter()
        .chain(after.iter().skip(1))
        .map(|operand| Word {
            text: operand.clone(),
            follows_a_link: false,
            is_only_a_part: false,
        })
        .collect()
}

fn removed_by_find(args: &[String]) -> Vec<Word> {
    let Some(end) = args.iter().position(|arg| arg == DELETES) else {
        return Vec::new();
    };
    let before = &args[..end];
    let starts = searched_by_find(before);
    let mut tests = before
        .iter()
        .skip_while(|arg| ["-H", "-L", "-P"].contains(&arg.as_str()))
        .skip_while(|arg| !arg.starts_with(['-', '(', '!']));
    let mut is_only_a_part = false;
    while let Some(test) = tests.next() {
        if LETS_NEARLY_EVERYTHING_THROUGH.contains(&test.as_str()) {
            tests.next();
        } else {
            is_only_a_part |= !LETS_EVERYTHING_THROUGH.contains(&test.as_str());
        }
    }
    let follows_a_link = before.iter().any(|arg| arg == "-H" || arg == "-L");
    starts
        .into_iter()
        .map(|start| Word {
            text: start.to_owned(),
            follows_a_link,
            is_only_a_part,
        })
        .collect()
}

fn removed_by_rsync(args: &[String]) -> Vec<Word> {
    let mut deletes = false;
    let mut operands: Vec<&str> = Vec::new();
    let mut words = args.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if word == ENDS_THE_FLAGS {
            operands.extend(words.by_ref());
        } else if word.starts_with("--") {
            if word == "--dry-run" || word == "--list-only" {
                return Vec::new();
            }
            deletes |= word == "--del" || word.starts_with("--delete");
            if RSYNC_OPTIONS_WITH_A_VALUE.contains(&word) {
                words.next();
            }
        } else if let Some(letters) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) {
            let value_at = letters.find(|letter| RSYNC_LETTERS_WITH_A_VALUE.contains(letter));
            if letters[..value_at.unwrap_or(letters.len())].contains('n') {
                return Vec::new();
            }
            if value_at.is_some_and(|at| at + 1 == letters.len()) {
                words.next();
            }
        } else {
            operands.push(word);
        }
    }
    let Some((into, sources)) = operands.split_last() else {
        return Vec::new();
    };
    let is_on_another_machine = into
        .split_once(':')
        .is_some_and(|(host, _)| !host.contains('/'));
    if !deletes || is_on_another_machine {
        return Vec::new();
    }
    let folders: BTreeSet<String> = sources
        .iter()
        .map(|source| {
            let name = source.rsplit(['/', ':']).next().unwrap_or_default();
            if ["", ".", ".."].contains(&name) {
                (*into).to_owned()
            } else {
                format!("{}/{name}", into.trim_end_matches('/'))
            }
        })
        .collect();
    folders
        .into_iter()
        .map(|text| Word {
            text,
            follows_a_link: true,
            is_only_a_part: false,
        })
        .collect()
}

fn set_in(pipelines: &[Pipeline], mut scope: Scope, names: &mut BTreeSet<String>) {
    for simple in pipelines.iter().flat_map(|pipeline| &pipeline.commands) {
        scope.enter(simple);
        names.extend(
            scope
                .sets(simple)
                .into_iter()
                .filter(|set| set.lasts)
                .map(|set| set.name),
        );
        set_in(&simple.substitutions(), scope.inside(), names);
        if let Some(script) = scope.script_of(simple) {
            set_in(&self::pipelines(&script), scope.given_to(simple), names);
        }
        scope.follow(simple);
    }
}

impl<'a> Shell<'a> {
    fn that_runs(command: &'a str, ran: &[RanIn], environment: Environment<'a>) -> Shell<'a> {
        let mut set = BTreeSet::new();
        set_in(&pipelines(command), Scope::default(), &mut set);
        let run_by = |programs: &[&str], found: &&RanIn| {
            programs
                .iter()
                .any(|program| found.ran.program == **program)
        };
        set.extend(
            ran.iter()
                .filter(|found| run_by(&SET_WHAT_THEY_NAME, found))
                .flat_map(|found| found.ran.args.iter().cloned()),
        );
        Shell {
            environment,
            set,
            may_set_anything: ran.iter().any(|found| run_by(&SET_ANYTHING, &found)),
            command,
        }
    }

    fn value(&self, name: &str, folder: Option<&Path>) -> Value {
        let is_given_a_default = ["=", ":="]
            .iter()
            .any(|gives| self.command.contains(&format!("${{{name}{gives}")));
        if self.set.contains(name) || is_given_a_default {
            return Value::Unknown;
        }
        if name == FOLDER_OF_THE_SHELL {
            return folder.map_or(Value::Unknown, |folder| {
                Value::Known(folder.to_string_lossy().into_owned())
            });
        }
        if let Some(value) = (self.environment)(name).filter(|value| !value.is_empty()) {
            return Value::Known(value);
        }
        let is_set_elsewhere = SET_BY_THE_SHELL_OR_THE_APP.contains(&name)
            || SET_BY_THE_SHELL_OR_THE_APP_BEGIN
                .iter()
                .any(|start| name.starts_with(start));
        if self.may_set_anything || is_set_elsewhere {
            Value::Unknown
        } else {
            Value::Unset
        }
    }

    fn expanded(&self, word: &str, folder: Option<&Path>) -> Expanded {
        let mut text = String::new();
        let mut rest = word;
        let mut unset = None;
        if let Some(below) = word
            .strip_prefix('~')
            .filter(|below| below.is_empty() || below.starts_with('/'))
        {
            let Some(home) = (self.environment)(HOME) else {
                return Expanded::Unknown;
            };
            text = home;
            rest = below;
        }
        while let Some(at) = rest.find('$') {
            text.push_str(&rest[..at]);
            let Some((name, after)) = variable_at(&rest[at + 1..]) else {
                break;
            };
            match self.value(name, folder) {
                Value::Known(value) => text.push_str(&value),
                Value::Unset if rest.len() == word.len() && at == 0 => {
                    unset = Some(name.to_owned());
                }
                Value::Unset => {}
                Value::Unknown => break,
            }
            rest = after;
        }
        let is_unknown =
            rest.contains('$') || rest.contains('`') || (text.is_empty() && rest.starts_with('~'));
        text.push_str(rest);
        match unset {
            Some(variable) => Expanded::BeginsWithUnset {
                variable,
                comes_out: text,
            },
            None if is_unknown => Expanded::Unknown,
            None => Expanded::To(text),
        }
    }

    fn leads_to(&self, word: &Word, found: &RanIn) -> Vec<Target> {
        let folder = found.folder.as_deref();
        let is_filled_in_later = found
            .filled_in_later
            .iter()
            .map(String::as_str)
            .chain([FILLED_IN_LATER])
            .any(|later| !later.is_empty() && word.text.contains(later));
        if is_filled_in_later {
            return Vec::new();
        }
        let text = if word.text.starts_with(WHERE_THE_CHECKOUT_BEGINS) {
            folder
                .and_then(|folder| in_the_checkout_around(folder, &word.text))
                .map(|path| path.to_string_lossy().into_owned())
        } else {
            match self.expanded(&word.text, folder) {
                Expanded::To(text) => Some(text),
                Expanded::Unknown => None,
                Expanded::BeginsWithUnset {
                    variable,
                    comes_out,
                } => {
                    return vec![Target::BeginsWithAnUnsetVariable {
                        variable,
                        comes_out,
                    }];
                }
            }
        };
        let Some(text) = text.filter(|text| !text.is_empty() && !word.is_only_a_part) else {
            return Vec::new();
        };
        let (from, below) = match text.strip_prefix('/') {
            Some(below) => (Path::new("/"), below.trim_start_matches('/')),
            None => match folder {
                Some(folder) => (folder, text.as_str()),
                None => return Vec::new(),
            },
        };
        let (named, takes_everything_in_it) = match below.rsplit_once('/') {
            Some((around, EVERYTHING_IN_IT)) => (around, true),
            None if below == EVERYTHING_IN_IT => ("", true),
            _ => (below, false),
        };
        let paths = if named.contains(READ_AS_A_PATTERN) {
            matching(from, named)
        } else {
            vec![from.join(named)]
        };
        let follows_a_link = word.follows_a_link
            || takes_everything_in_it
            || named.is_empty()
            || named.ends_with('/')
            || matches!(named.rsplit('/').next(), Some("." | ".."));
        paths
            .into_iter()
            .map(|path| Target::Path {
                path,
                follows_a_link,
            })
            .collect()
    }
}

fn variable_at(after_the_dollar: &str) -> Option<(&str, &str)> {
    let braced = after_the_dollar.strip_prefix('{');
    let text = braced.unwrap_or(after_the_dollar);
    let end = text
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(text.len());
    let (name, after) = text.split_at(end);
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    match braced {
        Some(_) => after.strip_prefix('}').map(|after| (name, after)),
        None => Some((name, after)),
    }
}
