use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::report::shell::{
    Pipeline, Ran, RanIn, Scope, WHERE_THE_CHECKOUT_BEGINS, in_the_checkout_around, pipelines,
};

use crate::patterns::{
    READ_AS_A_PATTERN, closing_brace, matching, with_braces_filled_in, without_dots,
};
use crate::switch_off::searched_by_find;

const ENDS_THE_FLAGS: &str = "--";
const FILLED_IN_LATER: &str = "{}";
const RUN_BY_THE_SHELL: [&str; 2] = ["$(", "`"];
const EVERYTHING_IN_IT: &str = "*";
const HOME: &str = "HOME";
const FOLDER_OF_THE_SHELL: &str = "PWD";
const MOST_BYTES_IN_AN_EXPANDED_FOLDER: usize = 4096;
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
const LETS_EVERYTHING_THROUGH: [&str; 25] = [
    DELETES,
    "-H",
    "-L",
    "-P",
    "-D",
    "-depth",
    "-d",
    "-daystart",
    "-xdev",
    "-mount",
    "-noleaf",
    "-warn",
    "-nowarn",
    "-print",
    "-print0",
    "-printf",
    "-fprint",
    "-fprint0",
    "-ls",
    "-fls",
    "-prune",
    "-regextype",
    "-follow",
    "-true",
    "-ignore_readdir_race",
];
const LETS_NEARLY_EVERYTHING_THROUGH: [&str; 3] = ["-mindepth", "-maxdepth", "-type"];
const FIND_WORDS_WITH_A_VALUE: [&str; 41] = [
    "-D",
    "-amin",
    "-anewer",
    "-atime",
    "-cmin",
    "-cnewer",
    "-context",
    "-ctime",
    "-files0-from",
    "-fls",
    "-fprint",
    "-fprint0",
    "-fstype",
    "-gid",
    "-group",
    "-ilname",
    "-iname",
    "-inum",
    "-ipath",
    "-iregex",
    "-iwholename",
    "-links",
    "-lname",
    "-maxdepth",
    "-mindepth",
    "-mmin",
    "-mtime",
    "-name",
    "-path",
    "-perm",
    "-printf",
    "-regex",
    "-regextype",
    "-samefile",
    "-size",
    "-type",
    "-uid",
    "-used",
    "-user",
    "-wholename",
    "-xtype",
];
const FIND_COMPARES_TWO_TIMES: &str = "-newer";
const FIND_WRITES_WITH_A_FORMAT: &str = "-fprintf";
const FIND_IS_TOLD_HOW_TO_PLAN: &str = "-O";
const FIND_RUNS_A_COMMAND: [&str; 4] = ["-exec", "-execdir", "-ok", "-okdir"];
const ENDS_THE_COMMAND: [&str; 2] = [";", "+"];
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
    Path {
        path: PathBuf,
        follows_a_link: bool,
    },
    Pattern {
        from: PathBuf,
        pattern: String,
        follows_a_link: bool,
    },
    BeginsWithAnUnsetVariable {
        variable: String,
        comes_out: String,
    },
    AfterACdToAnUnsetVariable {
        variable: String,
        folder_comes_out: String,
        below_it: String,
    },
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
    MeantToBeEmpty,
    Unknown,
}

struct Used<'a> {
    name: &'a str,
    changed_by: &'a str,
    after: &'a str,
}

enum Folder {
    Known(PathBuf),
    BeginsWithUnset { variable: String, comes_out: String },
    Unknown,
}

impl Folder {
    fn path(&self) -> Option<&Path> {
        match self {
            Folder::Known(folder) => Some(folder),
            Folder::BeginsWithUnset { .. } | Folder::Unknown => None,
        }
    }
}

#[derive(Default)]
struct Expression {
    is_negated: bool,
    chain_names_only_a_part: bool,
    an_earlier_branch_lets_nearly_everything_through: bool,
}

impl Expression {
    fn and(&mut self, names_only_a_part: bool) {
        let is_negated = std::mem::take(&mut self.is_negated);
        self.chain_names_only_a_part |= names_only_a_part && !is_negated;
    }

    fn or(&mut self) {
        self.an_earlier_branch_lets_nearly_everything_through |= !self.chain_names_only_a_part;
        self.chain_names_only_a_part = false;
    }

    fn names_only_a_part(&self) -> bool {
        self.chain_names_only_a_part && !self.an_earlier_branch_lets_nearly_everything_through
    }
}

enum Expanded {
    To(String),
    BeginsWithUnset { variable: String, comes_out: String },
    Unknown,
}

impl Target {
    pub fn filled_in(self) -> Vec<Target> {
        match self {
            Target::Pattern {
                from,
                pattern,
                follows_a_link,
            } => matching(&from, &pattern)
                .into_iter()
                .map(|path| Target::Path {
                    path,
                    follows_a_link,
                })
                .collect(),
            target => vec![target],
        }
    }

    pub fn may_be_held(&self, folder: &Path) -> bool {
        match self {
            Target::BeginsWithAnUnsetVariable { .. } | Target::AfterACdToAnUnsetVariable { .. } => {
                true
            }
            Target::Pattern { .. } => self
                .clone()
                .filled_in()
                .iter()
                .any(|target| target.may_be_held(folder)),
            Target::Path { path, .. } => {
                let path = without_dots(path);
                folder.starts_with(&path) || !path.starts_with(folder) || path.ends_with(".git")
            }
        }
    }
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
        let folder = shell.folder_of(found);
        for word in words {
            for target in shell.leads_to(&word, &folder, found) {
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
    let starts = searched_by_find(args);
    let Some(is_only_a_part) = deletes_only_a_part(args, starts[0]) else {
        return Vec::new();
    };
    let follows_a_link = args.iter().any(|arg| arg == "-H" || arg == "-L");
    starts
        .into_iter()
        .map(|start| Word {
            text: start.to_owned(),
            follows_a_link,
            is_only_a_part,
        })
        .collect()
}

fn deletes_only_a_part(args: &[String], first_start: &str) -> Option<bool> {
    let after_the_options = args.iter().position(|arg| arg == first_start);
    let mut words = args[after_the_options.unwrap_or_default()..]
        .iter()
        .map(String::as_str)
        .skip_while(|arg| !arg.starts_with(['-', '(', '!']));
    let mut open = vec![Expression::default()];
    let mut deletes_only_a_part = None;
    while let Some(word) = words.next() {
        if word == DELETES {
            let here = open.iter().any(|around| around.chain_names_only_a_part);
            deletes_only_a_part = Some(here && deletes_only_a_part.unwrap_or(true));
        }
        if word == "(" {
            open.push(Expression::default());
            continue;
        }
        if word == ")" && open.len() > 1 {
            let closed = open.pop()?;
            open.last_mut()?.and(closed.names_only_a_part());
            continue;
        }
        let around = open.last_mut()?;
        match word {
            "!" | "-not" => around.is_negated = !around.is_negated,
            "-a" | "-and" => {}
            "-o" | "-or" => around.or(),
            "," => *around = Expression::default(),
            test => {
                let mut value = None;
                if FIND_RUNS_A_COMMAND.contains(&test) {
                    words.find(|word| ENDS_THE_COMMAND.contains(word));
                } else if test == FIND_WRITES_WITH_A_FORMAT {
                    words.nth(1);
                } else if FIND_WORDS_WITH_A_VALUE.contains(&test)
                    || test.starts_with(FIND_COMPARES_TWO_TIMES)
                {
                    value = words.next();
                }
                let lets_nearly_everything_through = value == Some(EVERYTHING_IN_IT)
                    || LETS_EVERYTHING_THROUGH.contains(&test)
                    || LETS_NEARLY_EVERYTHING_THROUGH.contains(&test)
                    || test == FIND_WRITES_WITH_A_FORMAT
                    || test.starts_with(FIND_IS_TOLD_HOW_TO_PLAN);
                around.and(!lets_nearly_everything_through);
            }
        }
    }
    deletes_only_a_part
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

    fn comes_to(&self, used: &Used<'_>, folder: Option<&Path>) -> Value {
        let value = self.value(used.name, folder);
        let change = used.changed_by;
        let change = change.strip_prefix(':').unwrap_or(change);
        match (value, change.chars().next()) {
            (value, None) => value,
            (Value::Known(value), Some('-' | '=' | '?')) => Value::Known(value),
            (Value::Known(value), _) if change == "%/" => {
                Value::Known(value.strip_suffix('/').unwrap_or(&value).to_owned())
            }
            (Value::Known(_), Some('+')) | (Value::Unset, Some('-')) => {
                self.given_instead(&change[1..], folder)
            }
            (Value::Unset, Some('+')) => Value::MeantToBeEmpty,
            (Value::Unset, Some('=' | '?')) => Value::Unknown,
            (Value::Unset, _) => Value::Unset,
            (Value::Known(_) | Value::MeantToBeEmpty | Value::Unknown, _) => Value::Unknown,
        }
    }

    fn given_instead(&self, word: &str, folder: Option<&Path>) -> Value {
        if word.contains(['\'', '"', '\\']) {
            return if word.trim_matches(['\'', '"']).is_empty() {
                Value::MeantToBeEmpty
            } else {
                Value::Unknown
            };
        }
        match self.expanded(word, folder) {
            Expanded::To(text) if text.is_empty() => Value::MeantToBeEmpty,
            Expanded::To(text) => Value::Known(text),
            Expanded::BeginsWithUnset { comes_out, .. } if comes_out.is_empty() => Value::Unset,
            Expanded::BeginsWithUnset { .. } | Expanded::Unknown => Value::Unknown,
        }
    }

    fn expanded(&self, word: &str, folder: Option<&Path>) -> Expanded {
        let mut text = String::new();
        let mut rest = word;
        let mut unset = None;
        let mut is_meant_to_be_empty = false;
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
            let is_the_beginning = rest.len() == word.len() && at == 0;
            text.push_str(&rest[..at]);
            rest = &rest[at..];
            let Some(used) = variable_at(&rest[1..]) else {
                break;
            };
            match self.comes_to(&used, folder) {
                Value::Known(value) => text.push_str(&value),
                Value::Unknown => break,
                empty if is_the_beginning => {
                    unset = Some(used.name.to_owned());
                    is_meant_to_be_empty = matches!(empty, Value::MeantToBeEmpty);
                }
                Value::Unset | Value::MeantToBeEmpty => {}
            }
            rest = used.after;
        }
        let is_unknown =
            rest.contains('$') || rest.contains('`') || (text.is_empty() && rest.starts_with('~'));
        text.push_str(rest);
        match unset.filter(|_| !is_meant_to_be_empty || text.starts_with('/')) {
            Some(variable) => Expanded::BeginsWithUnset {
                variable,
                comes_out: text,
            },
            None if is_unknown => Expanded::Unknown,
            None => Expanded::To(text),
        }
    }

    fn folder_of(&self, found: &RanIn) -> Folder {
        found
            .folders_as_named()
            .into_iter()
            .fold(Folder::Unknown, |before, named| {
                self.folder_after_cd(named, before.path())
            })
    }

    fn folder_after_cd(&self, named: &Path, before: Option<&Path>) -> Folder {
        let text = named.to_string_lossy();
        if named.is_absolute() && (!text.contains('$') || named.is_dir()) {
            return Folder::Known(named.to_path_buf());
        }
        match self.expanded(&text, before) {
            Expanded::To(text) if text.len() > MOST_BYTES_IN_AN_EXPANDED_FOLDER => Folder::Unknown,
            Expanded::To(text) if text.starts_with('/') => Folder::Known(PathBuf::from(text)),
            Expanded::To(text) if !text.is_empty() => {
                before.map_or(Folder::Unknown, |folder| Folder::Known(folder.join(text)))
            }
            Expanded::BeginsWithUnset {
                variable,
                comes_out,
            } => Folder::BeginsWithUnset {
                variable,
                comes_out,
            },
            Expanded::To(_) | Expanded::Unknown => Folder::Unknown,
        }
    }

    fn leads_to(&self, word: &Word, folder: &Folder, found: &RanIn) -> Vec<Target> {
        with_braces_filled_in(&word.text)
            .iter()
            .filter_map(|text| self.one_leads_to(text, word, folder, found))
            .collect()
    }

    fn one_leads_to(
        &self,
        text: &str,
        word: &Word,
        folder: &Folder,
        found: &RanIn,
    ) -> Option<Target> {
        let filled_in_later = || {
            found
                .filled_in_later
                .iter()
                .map(String::as_str)
                .chain([FILLED_IN_LATER])
                .filter(|later| !later.is_empty())
        };
        if text.is_empty() || filled_in_later().any(|later| text.starts_with(later)) {
            return None;
        }
        if let Folder::BeginsWithUnset {
            variable,
            comes_out,
        } = folder
            && !text.starts_with(['/', '~', '$', '`'])
        {
            return Some(Target::AfterACdToAnUnsetVariable {
                variable: variable.clone(),
                folder_comes_out: comes_out.clone(),
                below_it: text.to_owned(),
            });
        }
        let folder = folder.path();
        let expanded = if text.starts_with(WHERE_THE_CHECKOUT_BEGINS) {
            in_the_checkout_around(folder?, text)?
                .to_string_lossy()
                .into_owned()
        } else {
            match self.expanded(text, folder) {
                Expanded::To(text) => text,
                Expanded::Unknown => return None,
                Expanded::BeginsWithUnset {
                    variable,
                    comes_out,
                } => {
                    return Some(Target::BeginsWithAnUnsetVariable {
                        variable,
                        comes_out,
                    });
                }
            }
        };
        let is_filled_in_later = filled_in_later().any(|later| text.contains(later));
        if expanded.is_empty() || is_filled_in_later || word.is_only_a_part {
            return None;
        }
        let (from, below) = match expanded.strip_prefix('/') {
            Some(below) => (Path::new("/"), below.trim_start_matches('/')),
            None => (folder?, expanded.as_str()),
        };
        let (named, takes_everything_in_it) = match below.rsplit_once('/') {
            Some((around, EVERYTHING_IN_IT)) => (around, true),
            None if below == EVERYTHING_IN_IT => ("", true),
            _ => (below, false),
        };
        let follows_a_link = word.follows_a_link
            || takes_everything_in_it
            || named.is_empty()
            || named.ends_with('/')
            || matches!(named.rsplit('/').next(), Some("." | ".."));
        Some(if named.contains(READ_AS_A_PATTERN) {
            Target::Pattern {
                from: from.to_path_buf(),
                pattern: named.to_owned(),
                follows_a_link,
            }
        } else {
            Target::Path {
                path: from.join(named),
                follows_a_link,
            }
        })
    }
}

fn variable_at(after_the_dollar: &str) -> Option<Used<'_>> {
    let braced = after_the_dollar.strip_prefix('{');
    let text = braced.unwrap_or(after_the_dollar);
    let end = text
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(text.len());
    let (name, after) = text.split_at(end);
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let (changed_by, after) = match braced {
        Some(_) => {
            let closes = closing_brace(after)?;
            (&after[..closes], &after[closes + 1..])
        }
        None => ("", after),
    };
    Some(Used {
        name,
        changed_by,
        after,
    })
}
