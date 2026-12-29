use crate::arguments::{self, Arguments, Positional, Takes, row_for};
use crate::names;
use crate::paths;
use crate::shell;
use crate::sources::Runner;
use crate::tools::{self, Meaning};
use crate::wrappers::{self, Wrapped, is_assignment};
use crate::{Does, Kind};

pub const PYTHONS: &[&str] = &["python", "python3", "python2"];
pub const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];
pub const RUN_A_FILE: &[&str] = &[
    "node", "bun", "deno", "tsx", "ts-node", "ruby", "perl", "php", "source", ".",
];
const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const RUN_SCRIPTS_BY_NAME: &[&str] = &["npm-run-all", "npm-run-all2", "run-s", "run-p"];
const NPM_RUNS_A_SCRIPT: &[&str] = &["run", "run-script", "test", "t", "tst", "start"];
const TURBO_COMMANDS: &[&str] = &[
    "bin",
    "boundaries",
    "completion",
    "config",
    "daemon",
    "gen",
    "generate",
    "info",
    "link",
    "login",
    "logout",
    "ls",
    "prune",
    "query",
    "scan",
    "telemetry",
    "unlink",
];
const RUN_A_FILE_BY_A_SUBCOMMAND: &[&str] = &["bun", "deno"];
const ONLY_PARSE_A_FILE: &[(&[&str], &[&str])] = &[
    (SHELLS, &["-n"]),
    (&["node"], &["-c", "--check"]),
    (&["ruby", "perl"], &["-c"]),
    (&["php"], &["-l"]),
];
const DRY_RUNS: &[(&[&str], &[&str])] = &[
    (
        &["make", "gmake"],
        &["-n", "--just-print", "--recon", "-q", "--question"],
    ),
    (&["git", "rsync"], &["-n"]),
    (&["turbo"], &["--dry"]),
];
const DRY_RUN: &str = "--dry-run";
const REALLY_RUNS: &[&str] = &["none", "false"];
const MAKE_ONLY_TELLS: &[&str] = &["-h", "--help", "-v", "--version"];
const JUST_ONLY_TELLS: &[&str] = &[
    "-h",
    "--help",
    "-V",
    "--version",
    "-l",
    "--list",
    "-s",
    "--show",
    "--summary",
    "--dump",
    "--evaluate",
    "--groups",
    "--variables",
    "--usage",
    "--man",
    "--changelog",
    "--completions",
];
const CARGO_RUN_NAMES: &[&str] = &["--bin", "--example", "-p", "--package"];
const PLAIN_SWITCHES: &[&str] = &["-q", "-v", "-y"];
const NAME_A_BUILD: &[&str] = &[
    "config",
    "configuration",
    "flavor",
    "mode",
    "profile",
    "target",
    "type",
    "variant",
];
const DEEPEST: usize = 6;
const ONLY_TELL: &[&str] = &["--help", "--version"];
const LISTS_ITS_TESTS: &str = "--list";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Where {
    Upward(String),
    File(String),
    Here(String),
    Everywhere,
    Package(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub runner: Runner,
    pub name: Option<String>,
    pub at: Where,
    pub is_a_dry_run: bool,
    pub may_run_program: bool,
}

pub trait Known {
    fn has(&self, call: &Call) -> bool;
    fn takes_arguments(&self, call: &Call) -> bool;

    fn package(&self, _manager: &str, from: Option<&str>, name: &str) -> Where {
        if name.starts_with('.')
            && !name.contains(MAY_PICK_SOME)
            && !name.contains("...")
            && let Some(path) = from.and_then(|from| paths::joined(from, name))
        {
            return Where::Here(path);
        }
        Where::Package(name.to_owned())
    }
}

#[derive(Debug)]
pub struct Ran {
    pub given: Vec<String>,
    pub given_in: Option<String>,
    pub words: Vec<String>,
    pub around: Vec<String>,
    pub directory: Option<String>,
    pub calls: Vec<Call>,
    pub has_more: bool,
    pub kinds: Vec<Kind>,
    pub only_installs: bool,
    pub is_unknown: bool,
    pub fails_the_text: bool,
    pub asserts: bool,
}

#[derive(Debug, Default)]
pub struct Reading {
    pub ran: Vec<Ran>,
    pub kinds: Vec<(Kind, String)>,
    pub acts: Vec<(Does, String)>,
    pub calls: Vec<Call>,
    pub ran_unknown: bool,
    pub ran_known: bool,
}

pub fn read(texts: &[String], directory: Option<&str>, known: &dyn Known) -> Reading {
    read_with(&[], texts, directory, known)
}

pub fn read_with(
    settings: &[String],
    texts: &[String],
    directory: Option<&str>,
    known: &dyn Known,
) -> Reading {
    let mut reader = Reader::of(known);
    for text in texts {
        reader.around = settings.to_vec();
        reader.text(text, directory, 0);
    }
    reader.reading
}

pub fn read_words(words: &[String], directory: Option<&str>, known: &dyn Known) -> Reading {
    let mut reader = Reader::of(known);
    reader.command(words, directory, 0);
    reader.reading
}

struct WhateverSaysItChecks;

impl Known for WhateverSaysItChecks {
    fn has(&self, call: &Call) -> bool {
        call.runner != Runner::Cargo && call.name.as_deref().is_some_and(names::says_it_checks)
    }

    fn takes_arguments(&self, _: &Call) -> bool {
        true
    }
}

pub fn only_tells(words: &[String]) -> bool {
    let mut its_own = words.iter().take_while(|word| *word != "--");
    its_own.any(|word| ONLY_TELL.contains(&word.as_str()))
        || words.iter().any(|word| word == LISTS_ITS_TESTS)
}

pub fn kind_of_check_run_by(words: &[String]) -> Option<Kind> {
    if only_tells(words) {
        return None;
    }
    let mut reader = Reader::of(&WhateverSaysItChecks);
    reader.command(words, Some(paths::TOP), 0);
    let Reading {
        kinds, acts, calls, ..
    } = reader.reading;
    if !acts.is_empty() {
        return None;
    }
    let by_name = |call: &Call| {
        let said = call.name.as_deref().and_then(names::kind);
        said.map_or(Kind::CannotTell, |(kind, _)| kind)
    };
    kinds
        .first()
        .map(|(kind, _)| *kind)
        .or_else(|| calls.iter().find(|call| !call.is_a_dry_run).map(by_name))
}

struct Reader<'a> {
    known: &'a dyn Known,
    reading: Reading,
    is_a_dry_run: bool,
    fails_the_text: bool,
    asserts: bool,
    around: Vec<String>,
    given: Vec<String>,
    given_in: Option<String>,
}

const MAY_PICK_SOME: &[char] = &['*', '[', '{', '!', '^'];
const EXPORT: &str = "export";
const NEGATED: &str = "!";

struct OwnWords {
    place_a_call: &'static [&'static str],
    pick_packages: &'static [&'static str],
    count_jobs: &'static [&'static str],
    say_nothing_more: &'static [&'static str],
    name_a_package: &'static [&'static str],
    are_read_after_a_name: bool,
}

const OF_ANY_OTHER: OwnWords = OwnWords {
    place_a_call: &[],
    pick_packages: &[],
    count_jobs: &[],
    say_nothing_more: &[],
    name_a_package: &[],
    are_read_after_a_name: false,
};
const OF_NPM: OwnWords = OwnWords {
    place_a_call: &["-C", "--prefix"],
    pick_packages: &["--workspace", "-w"],
    say_nothing_more: &[
        "run",
        "run-script",
        "t",
        "tst",
        "--workspaces",
        "-ws",
        "-s",
        "--silent",
        "--if-present",
    ],
    are_read_after_a_name: true,
    ..OF_ANY_OTHER
};
const OF_ANOTHER_PACKAGE_MANAGER: OwnWords = OwnWords {
    place_a_call: &["-C", "--dir", "--prefix", "--cwd"],
    pick_packages: &["--filter", "-F"],
    say_nothing_more: &[
        "run",
        "run-script",
        "t",
        "tst",
        "-r",
        "--recursive",
        "-w",
        "--workspace-root",
        "-s",
        "--silent",
        "--if-present",
    ],
    ..OF_ANY_OTHER
};
const OF_YARN: OwnWords = OwnWords {
    name_a_package: &["workspace"],
    ..OF_ANOTHER_PACKAGE_MANAGER
};
const OF_MAKE: OwnWords = OwnWords {
    place_a_call: &["-C", "--directory", "-f", "--file", "--makefile"],
    count_jobs: &["-j", "--jobs"],
    say_nothing_more: &["-s", "--silent", "--quiet", "--no-print-directory"],
    are_read_after_a_name: true,
    ..OF_ANY_OTHER
};
const OF_JUST: OwnWords = OwnWords {
    place_a_call: &["-f", "--justfile", "-d", "--working-directory"],
    ..OF_ANY_OTHER
};
const OF_TURBO: OwnWords = OwnWords {
    place_a_call: &["--cwd"],
    pick_packages: &["--filter", "-F"],
    say_nothing_more: &["run"],
    are_read_after_a_name: true,
    ..OF_ANY_OTHER
};
const OF_LERNA: OwnWords = OwnWords {
    say_nothing_more: &["run"],
    ..OF_ANY_OTHER
};

impl OwnWords {
    fn of(program: &str) -> &'static OwnWords {
        match program {
            "npm" => &OF_NPM,
            "pnpm" | "bun" => &OF_ANOTHER_PACKAGE_MANAGER,
            "yarn" => &OF_YARN,
            "make" | "gmake" => &OF_MAKE,
            "just" => &OF_JUST,
            "turbo" => &OF_TURBO,
            "lerna" => &OF_LERNA,
            _ => &OF_ANY_OTHER,
        }
    }
}

const SAY_NOTHING_MORE_AROUND: &[&str] = &[
    "npx",
    "bunx",
    "uvx",
    "exec",
    "command",
    "time",
    "uv",
    "run",
    "tool",
    "poetry",
    "pdm",
    "pipenv",
    "rye",
    "bundle",
    "go",
    "then",
    "do",
    "else",
    "if",
    "elif",
    "while",
    "until",
    "{",
    NEGATED,
    "env",
    "cross-env",
    "--",
    "-y",
    "--yes",
];

fn is_a_number(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| c.is_ascii_digit())
}

fn has_more_than_the_names(
    program: &str,
    rest: &[String],
    calls: &[Call],
    known: &dyn Known,
) -> bool {
    let own = OwnWords::of(program);
    let has = |words: &[&str], word: &str| words.contains(&word);
    let mut has_named = false;
    let mut takes_the_rest = false;
    let mut at = 0;
    while let Some(word) = rest.get(at) {
        at += 1;
        if word == "--" {
            return at < rest.len();
        }
        let named = calls
            .iter()
            .find(|call| call.name.as_deref() == Some(word.as_str()));
        if let Some(call) = named.filter(|_| !takes_the_rest) {
            let takes_one_name = !matches!(program, "make" | "gmake" | "just" | "turbo");
            has_named = true;
            takes_the_rest = takes_one_name || known.takes_arguments(call);
            continue;
        }
        if has_named && !(own.are_read_after_a_name && word.starts_with('-')) {
            return true;
        }
        let (flag, joined) = match word.split_once('=') {
            Some((flag, value)) if flag.starts_with('-') => (flag, Some(value)),
            _ => (word.as_str(), None),
        };
        let next = rest.get(at).map(String::as_str);
        if has(own.pick_packages, flag) {
            at += usize::from(joined.is_none());
            let picked = joined.or(next);
            if picked.is_some_and(|value| value.contains(MAY_PICK_SOME) || value.contains("...")) {
                return true;
            }
        } else if has(own.place_a_call, flag) || has(own.name_a_package, flag) {
            at += usize::from(joined.is_none());
        } else if has(own.count_jobs, flag) {
            at += usize::from(joined.is_none() && next.is_some_and(is_a_number));
        } else {
            let counts_jobs = own
                .count_jobs
                .iter()
                .any(|flag| word.strip_prefix(flag).is_some_and(is_a_number));
            if !counts_jobs && !has(own.say_nothing_more, word) {
                return true;
            }
        }
    }
    false
}

fn as_typed_in(directory: Option<&str>, words: &[String]) -> Vec<String> {
    let typed = |word: &String| paths::as_typed_in(directory?, word);
    words
        .iter()
        .map(|word| typed(word).unwrap_or_else(|| word.clone()))
        .collect()
}

fn typed_throughout(directory: Option<&str>, words: &[String]) -> Vec<String> {
    let words = as_typed_in(directory, words);
    match directory {
        Some(directory) => words
            .iter()
            .map(|word| paths::typed_throughout(directory, word))
            .collect(),
        None => words,
    }
}

fn settings_first(around: &mut [String]) {
    around.sort_by_key(|word| {
        let is_a_setting = is_assignment(word);
        (!is_a_setting, is_a_setting.then(|| word.clone()))
    });
}

fn options_to_only_parse(program: &str) -> &'static [&'static str] {
    row_for(ONLY_PARSE_A_FILE, program).unwrap_or_default()
}

fn file_among<'a>(program: &str, named: &[&'a str]) -> Option<&'a str> {
    let has_a_subcommand =
        RUN_A_FILE_BY_A_SUBCOMMAND.contains(&program) && named.first() == Some(&"run");
    named.get(usize::from(has_a_subcommand)).copied()
}

pub fn file_run_by(words: &[String]) -> Option<&str> {
    let (first, rest) = words.split_first()?;
    let program = paths::unversioned(paths::file_name(first));
    let reads_a_file = [SHELLS, PYTHONS, RUN_A_FILE]
        .iter()
        .any(|programs| programs.contains(&program));
    if !reads_a_file {
        return first.contains(['/', '.']).then_some(first);
    }
    let (options, _) = arguments::leading(rest, Takes::by(program));
    if options.has(options_to_only_parse(program)) {
        return None;
    }
    file_among(program, &Arguments::of(program, rest).words())
}

fn says_dry_run(words: &[String]) -> bool {
    let said = words.iter().enumerate().rev().find_map(|(at, word)| {
        let after = word.strip_prefix(DRY_RUN)?;
        if after.is_empty() {
            return Some(words.get(at + 1).map_or("", String::as_str));
        }
        after.strip_prefix('=')
    });
    said.is_some_and(|value| !REALLY_RUNS.contains(&value))
}

fn is_a_dry_run(program: &str, rest: &[String]) -> bool {
    if program == "concurrently" || RUN_SCRIPTS_BY_NAME.contains(&program) {
        return false;
    }
    if SHELLS.contains(&program) {
        let (options, _) = arguments::leading(rest, Takes::by(program));
        return !options.has(&["-c"]) && says_dry_run(rest);
    }
    if program == "just" {
        let (options, _) = arguments::leading(rest, Takes::by(program));
        return options.has(&["-n"]) || says_dry_run(rest);
    }
    let given = Arguments::of(program, rest);
    let runs_a_script = given
        .words()
        .first()
        .is_some_and(|word| NPM_RUNS_A_SCRIPT.contains(word));
    if program == "npm" && runs_a_script {
        return rest
            .iter()
            .position(|word| word == "--")
            .is_some_and(|ends| says_dry_run(&rest[ends..]));
    }
    says_dry_run(rest)
        || given
            .options
            .has(row_for(DRY_RUNS, program).unwrap_or_default())
}

fn value_of<'a>(words: &'a [String], flags: &[&str]) -> Option<&'a str> {
    words.iter().enumerate().find_map(|(at, word)| {
        if flags.contains(&word.as_str()) {
            return words.get(at + 1).map(String::as_str);
        }
        let (flag, value) = word.split_once('=')?;
        flags.contains(&flag).then_some(value)
    })
}

fn is_only_a_value(given: &Positional<'_>) -> bool {
    let Some(option) = given.after_the_option else {
        return false;
    };
    if !option.starts_with("--") {
        return !PLAIN_SWITCHES.contains(&option);
    }
    let is_a_file_name = given.word.contains(['.', '/']);
    let is_a_build = given.word == "Release"
        || names::words(option)
            .iter()
            .any(|word| NAME_A_BUILD.contains(&word.as_str()));
    is_a_file_name || is_a_build
}

fn act_named_by(given: &Positional<'_>) -> Option<Does> {
    if is_only_a_value(given) {
        return None;
    }
    Some(names::act(paths::stem(given.word))?.0)
}

fn act_in(program: &str, rest: &[String]) -> Option<(Does, String)> {
    let given = Arguments::of(program, rest);
    let mut still_to_see = 1;
    for (at, given) in given.positionals.iter().enumerate() {
        if let Some(does) = act_named_by(given) {
            return Some((does, given.word.to_owned()));
        }
        let goes_on = given.may_be_a_value() || (at == 0 && given.word == "run");
        still_to_see -= usize::from(!goes_on);
        if still_to_see == 0 {
            break;
        }
    }
    None
}

impl<'a> Reader<'a> {
    fn of(known: &'a dyn Known) -> Reader<'a> {
        Reader {
            known,
            reading: Reading::default(),
            is_a_dry_run: false,
            fails_the_text: true,
            asserts: false,
            around: Vec::new(),
            given: Vec::new(),
            given_in: None,
        }
    }

    fn text(&mut self, text: &str, directory: Option<&str>, depth: usize) {
        if depth > DEEPEST {
            self.reading.ran_unknown = true;
            self.reading.ran.push(Ran {
                given: vec![text.to_owned()],
                given_in: None,
                words: vec![text.to_owned()],
                around: Vec::new(),
                directory: None,
                calls: Vec::new(),
                has_more: true,
                kinds: Vec::new(),
                only_installs: false,
                is_unknown: true,
                fails_the_text: false,
                asserts: false,
            });
            return;
        }
        let fails_the_text = self.fails_the_text;
        let asserts = self.asserts;
        let around = self.around.len();
        let given = std::mem::take(&mut self.given);
        let given_in = self.given_in.take();
        for ran in shell::commands(text, directory) {
            if !ran.asserts {
                self.fails_the_text = false;
                for inner in &ran.quoted_substitutions {
                    self.text(inner, ran.directory.as_deref(), depth + 1);
                }
            }
            self.fails_the_text = fails_the_text && ran.fails_the_text;
            self.asserts = ran.asserts;
            let settings = self.around.len();
            if ran.fails_when_it_passes {
                self.around.push(NEGATED.to_owned());
            }
            self.command(&ran.words, ran.directory.as_deref(), depth);
            self.around.truncate(settings);
            self.exports(&ran.words);
        }
        self.around.truncate(around);
        self.fails_the_text = fails_the_text;
        self.asserts = asserts;
        self.given = given;
        self.given_in = given_in;
    }

    fn exports(&mut self, words: &[String]) {
        let Some(at) = words.iter().position(|word| word == EXPORT) else {
            return;
        };
        let is_the_command = words[..at]
            .iter()
            .all(|word| SAY_NOTHING_MORE_AROUND.contains(&word.as_str()));
        if is_the_command {
            let named = words[at + 1..].iter().filter(|word| !word.starts_with('-'));
            self.around.extend(named.map(|word| {
                if is_assignment(word) {
                    word.clone()
                } else {
                    format!("{word}=${word}")
                }
            }));
        }
    }

    fn wrapped(&mut self, wrapped: Wrapped<'_>, directory: Option<&str>, depth: usize) {
        match wrapped {
            Wrapped::Text(text) => self.text(&text, directory, depth + 1),
            Wrapped::Command(words) => self.command(words, directory, depth),
        }
    }

    fn command(&mut self, given: &[String], directory: Option<&str>, depth: usize) {
        if !self.given.is_empty() {
            return self.within_the_given(given, directory, depth);
        }
        self.given = typed_throughout(directory, given);
        self.given_in = directory.map(str::to_owned);
        self.within_the_given(given, directory, depth);
        self.given.clear();
        self.given_in = None;
    }

    fn within_the_given(&mut self, given: &[String], directory: Option<&str>, depth: usize) {
        let (wrapped, directories) = wrappers::unwrapped(given);
        let mut directory = directory.map(std::borrow::Cow::Borrowed);
        for to in directories {
            directory = directory
                .and_then(|from| paths::joined(&from, to))
                .map(std::borrow::Cow::Owned);
        }
        let directory = directory.as_deref();
        let words = match wrapped {
            Wrapped::Text(text) => {
                let settings = self.around.len();
                let given = given.iter().filter(|word| is_assignment(word)).cloned();
                self.around.extend(given);
                self.text(&text, directory, depth + 1);
                self.around.truncate(settings);
                return;
            }
            Wrapped::Command(words) => as_typed_in(directory, words),
        };
        let Some((first, rest)) = words.split_first() else {
            return;
        };
        let settings = self.around.len();
        self.around.extend(
            given[..given.len() - words.len()]
                .iter()
                .filter(|word| !SAY_NOTHING_MORE_AROUND.contains(&word.as_str()))
                .cloned(),
        );
        let program = paths::unversioned(paths::file_name(first));
        let is_a_dry_run = is_a_dry_run(program, rest);
        let around = std::mem::replace(&mut self.is_a_dry_run, is_a_dry_run);
        let ran_unknown = std::mem::take(&mut self.reading.ran_unknown);
        let before = (
            self.reading.ran.len(),
            self.reading.calls.len(),
            self.reading.kinds.len(),
            self.reading.acts.len(),
        );
        self.program(first, rest, directory, depth);
        let (ran, calls, kinds, acts) = before;
        if self.reading.ran.len() == ran {
            let calls = self.reading.calls[calls..].to_vec();
            let acts = &self.reading.acts[acts..];
            let mut around = typed_throughout(directory, &self.around);
            settings_first(&mut around);
            self.reading.ran.push(Ran {
                given: self.given.clone(),
                given_in: self.given_in.clone(),
                words: typed_throughout(directory, &words),
                around,
                directory: directory.map(str::to_owned),
                has_more: is_a_dry_run
                    || has_more_than_the_names(program, rest, &calls, self.known),
                kinds: self.reading.kinds[kinds..]
                    .iter()
                    .map(|(kind, _)| *kind)
                    .collect(),
                only_installs: calls.is_empty()
                    && !acts.is_empty()
                    && acts.iter().all(|(does, _)| *does == Does::Installs),
                is_unknown: self.reading.ran_unknown,
                calls,
                fails_the_text: self.fails_the_text,
                asserts: self.asserts,
            });
        }
        self.around.truncate(settings);
        if is_a_dry_run {
            self.reading.ran_known = true;
            self.reading.ran_unknown = false;
        }
        self.reading.ran_unknown |= ran_unknown;
        self.is_a_dry_run = around;
    }

    fn program(&mut self, first: &str, rest: &[String], directory: Option<&str>, depth: usize) {
        let program = paths::unversioned(paths::file_name(first));
        if PACKAGE_MANAGERS.contains(&program) {
            return self.package_manager(program, rest, directory, depth);
        }
        let given = Arguments::of(program, rest);
        let named = given.words();
        match program {
            _ if SHELLS.contains(&program) => self.shell(program, rest, directory, depth),
            "concurrently" => {
                for text in named {
                    match text.split_once(':') {
                        Some((manager, script)) if PACKAGE_MANAGERS.contains(&manager) => {
                            self.text(&format!("{manager} run {script}"), directory, depth + 1);
                        }
                        _ => self.text(text, directory, depth + 1),
                    }
                }
            }
            _ if RUN_SCRIPTS_BY_NAME.contains(&program) => {
                for name in named {
                    self.text(&format!("npm run {name}"), directory, depth + 1);
                }
            }
            "turbo" | "lerna" if named.first() == Some(&"run") => self.everywhere(&named[1..]),
            "turbo" if named.first() == Some(&"watch") => self.everywhere(&named[1..]),
            "turbo" if self.are_turbo_tasks(&named) => self.everywhere(&named),
            "nx" if matches!(named.first(), Some(&("run-many" | "affected"))) => {
                let targets = given.options.value(&["-t", "--target", "--targets"]);
                let targets: Vec<&str> = targets
                    .into_iter()
                    .flat_map(|names| names.split(','))
                    .chain(named[1..].iter().copied())
                    .collect();
                self.everywhere(&targets);
            }
            "make" | "gmake" => self.make(&given, directory),
            "just" if !rest.iter().any(|flag| flag == "--fmt") => self.just(rest, directory),
            "cargo" => self.cargo(rest, directory),
            _ => self.tool(first, rest),
        }
    }

    fn shell(&mut self, shell: &str, rest: &[String], directory: Option<&str>, depth: usize) {
        let (options, after) = arguments::leading(rest, Takes::by(shell));
        match after.split_first() {
            Some((text, _)) if options.has(&["-c"]) => {
                let text = shell::exiting_on_error(text, options.has(&["-e"]));
                self.text(&text, directory, depth + 1);
            }
            _ if options.has(options_to_only_parse(shell)) => self.reading.ran_known = true,
            Some((file, given)) => self.file(file, given),
            None => self.reading.ran_unknown = true,
        }
    }

    fn are_turbo_tasks(&self, names: &[&str]) -> bool {
        let is_a_command = names
            .first()
            .is_some_and(|first| TURBO_COMMANDS.contains(first));
        !is_a_command
            && names.iter().any(|name| {
                self.known
                    .has(&self.call_to(Runner::Package, Some(name), Where::Everywhere))
            })
    }

    fn everywhere(&mut self, names: &[&str]) {
        if names.is_empty() {
            self.reading.ran_unknown = true;
        }
        for name in names {
            self.call(Runner::Package, Some(name), Some(Where::Everywhere));
        }
    }

    fn call_to(&self, runner: Runner, name: Option<&str>, at: Where) -> Call {
        Call {
            runner,
            name: name.map(str::to_owned),
            at,
            is_a_dry_run: self.is_a_dry_run,
            may_run_program: false,
        }
    }

    fn call(&mut self, runner: Runner, name: Option<&str>, at: Option<Where>) {
        match at.map(|at| self.call_to(runner, name, at)) {
            Some(call) if self.known.has(&call) => self.reading.calls.push(call),
            _ => match name.and_then(|name| Some((names::act(name)?.0, name))) {
                Some((does, name)) => self.act(does, name),
                None => self.reading.ran_unknown = true,
            },
        }
    }

    fn package_manager(
        &mut self,
        manager: &str,
        words: &[String],
        directory: Option<&str>,
        depth: usize,
    ) {
        let mut at = directory.map(|directory| Where::Upward(directory.to_owned()));
        let mut selector = None;
        let mut recursive = false;
        let mut rest = words;
        let mut runs = false;
        while let [word, after @ ..] = rest {
            let (flag, inline) = match word.split_once('=') {
                Some((flag, value)) if flag.starts_with('-') => (flag, Some(value)),
                _ => (word.as_str(), None),
            };
            let value = inline.or_else(|| after.first().map(String::as_str));
            let past_the_value = if inline.is_some() {
                after
            } else {
                after.get(1..).unwrap_or(&[])
            };
            match flag {
                "-C" | "--dir" | "--prefix" | "--cwd" => {
                    at = directory
                        .zip(value)
                        .and_then(|(from, to)| paths::joined(from, to))
                        .map(Where::Here);
                    rest = past_the_value;
                }
                "--filter" | "-F" => {
                    selector = value;
                    rest = past_the_value;
                }
                "--workspace" | "-w" if manager == "npm" => {
                    selector = value;
                    rest = past_the_value;
                }
                "-w" | "--workspace-root" => {
                    at = Some(Where::Here(String::from(paths::TOP)));
                    rest = after;
                }
                "-r" | "--recursive" | "--workspaces" | "-ws" => {
                    recursive = true;
                    rest = after;
                }
                "workspace" if manager == "yarn" => {
                    selector = after.first().map(String::as_str);
                    rest = after.get(1..).unwrap_or(&[]);
                }
                "workspaces" if manager == "yarn" => {
                    recursive = true;
                    rest = after
                        .iter()
                        .position(|word| word == "run")
                        .map_or(&[], |run| &after[run..]);
                }
                "run" | "run-script" if !runs => {
                    runs = true;
                    rest = after;
                }
                flag if Takes::by(manager).the_next_word(flag, value) => {
                    rest = past_the_value;
                }
                flag if flag.starts_with('-') => rest = after,
                _ => break,
            }
        }
        let Some((first, after)) = rest.split_first() else {
            if manager == "yarn" && !runs {
                self.act(Does::Installs, "yarn");
            }
            return;
        };
        let execution = (!runs && matches!(first.as_str(), "exec" | "x" | "dlx"))
            .then(|| wrappers::run_by_a_package_manager(after));
        let options = rest
            .iter()
            .position(|word| word == "--")
            .map_or(rest, |ends| &rest[..ends]);
        let late = match &execution {
            Some((_, folder)) if manager != "npm" => *folder,
            _ => value_of(options, &["--prefix", "--cwd"]),
        };
        if let Some(late) = late {
            at = directory
                .and_then(|from| paths::joined(from, late))
                .map(Where::Here);
        }
        if manager == "npm" {
            selector = value_of(options, &["--workspace", "-w"]).or(selector);
            recursive |= options.iter().any(|word| word == "--workspaces");
        }
        if manager == "npm" && execution.is_some() && selector.is_none() && !recursive {
            at = directory.map(|directory| Where::Upward(directory.to_owned()));
        }
        if let Some(name) = selector {
            let from = match &at {
                Some(Where::Here(from) | Where::Upward(from)) => Some(from.as_str()),
                _ => None,
            };
            let relative = name.starts_with('.') || name.contains('/') && !name.starts_with('@');
            at = (from.is_some() || !relative).then(|| self.known.package(manager, from, name));
        } else if recursive {
            at = Some(Where::Everywhere);
        }
        if let Some((within, _)) = execution {
            if depth <= DEEPEST {
                let directory = match &at {
                    Some(Where::Here(from) | Where::Upward(from)) => Some(from.as_str()),
                    Some(selection) => {
                        let call = self.call_to(Runner::Package, None, selection.clone());
                        if self.known.has(&call) {
                            self.reading.calls.push(call);
                            return;
                        }
                        None
                    }
                    None => None,
                };
                self.wrapped(within, directory, depth + 1);
            }
            return;
        }
        let said = format!("{manager} {first}");
        match first.as_str() {
            name if runs => {
                let call = at
                    .clone()
                    .map(|at| self.call_to(Runner::Package, Some(name), at));
                if let Some(mut call) = call.filter(|call| self.known.has(call)) {
                    call.may_run_program = matches!(manager, "yarn" | "bun");
                    self.reading.calls.push(call);
                } else if manager != "npm" && names::act(name).is_none() {
                    self.command(rest, directory, depth);
                } else {
                    self.call(Runner::Package, Some(name), at);
                }
            }
            "install" | "i" | "ci" | "add" | "clean-install" | "install-test" | "it" => {
                self.act(Does::Installs, &said);
            }
            "publish" => self.act(Does::Publishes, &said),
            "npm" if after.first().is_some_and(|word| word == "publish") => {
                self.act(Does::Publishes, &format!("{said} publish"));
            }
            "test" | "build" if manager == "bun" => self.tool(manager, rest),
            "test" | "t" | "tst" => self.call(Runner::Package, Some("test"), at),
            "start" => self.call(Runner::Package, Some("start"), at),
            "audit" => self.is(Kind::Lint, &said),
            _ if manager == "npm" => self.reading.ran_unknown = true,
            name => {
                let call = at.map(|at| self.call_to(Runner::Package, Some(name), at));
                match call {
                    Some(mut call) if self.known.has(&call) => {
                        call.may_run_program = true;
                        self.reading.calls.push(call);
                    }
                    _ if name == "deploy" => self.act(Does::Deploys, &said),
                    _ if manager == "bun" => self.tool(manager, rest),
                    _ if depth <= DEEPEST => self.command(rest, directory, depth + 1),
                    _ => self.reading.ran_unknown = true,
                }
            }
        }
    }

    fn make(&mut self, given: &Arguments<'_>, directory: Option<&str>) {
        if given.options.has(MAKE_ONLY_TELLS) {
            self.reading.ran_known = true;
            return;
        }
        let directory = match given.options.value(&["-C", "--directory"]) {
            Some(to) => directory.and_then(|from| paths::joined(from, to)),
            None => directory.map(str::to_owned),
        };
        let at = match given.options.value(&["-f", "--file", "--makefile"]) {
            Some(file) => directory
                .and_then(|from| paths::joined(&from, file))
                .map(Where::File),
            None => directory.map(Where::Here),
        };
        let is_a_number_of_jobs = |given: &Positional<'_>| {
            given.may_be_a_value() && given.word.chars().all(|c| c.is_ascii_digit())
        };
        let targets: Vec<&str> = given
            .positionals
            .iter()
            .filter(|given| !is_a_number_of_jobs(given) && !is_assignment(given.word))
            .map(|given| given.word)
            .collect();
        if targets.is_empty() {
            self.call(Runner::Make, None, at.clone());
        }
        for target in targets {
            self.call(Runner::Make, Some(target), at.clone());
        }
    }

    fn just(&mut self, words: &[String], directory: Option<&str>) {
        let (options, mut rest) = arguments::leading(words, Takes::by("just"));
        if options.has(JUST_ONLY_TELLS) {
            self.reading.ran_known = true;
            return;
        }
        if options.has(&["--set"]) {
            rest = rest.get(1..).unwrap_or(&[]);
        }
        let to = options.value(&["-d", "--working-directory"]);
        let at = match options.value(&["-f", "--justfile"]) {
            Some(file) => directory
                .and_then(|from| paths::joined(from, file))
                .map(Where::File),
            None => directory
                .and_then(|from| paths::joined(from, to.unwrap_or(".")))
                .map(Where::Upward),
        };
        let mut named = Arguments::of("just", rest).words();
        named.retain(|word| !is_assignment(word));
        if named.is_empty() {
            if options.has(&["--choose"]) {
                self.reading.ran_unknown = true;
            } else {
                self.call(Runner::Just, None, at.clone());
            }
        }
        for name in named {
            self.call(Runner::Just, Some(name), at.clone());
            let takes_the_rest = at.clone().is_none_or(|at| {
                let call = self.call_to(Runner::Just, Some(name), at);
                !self.known.has(&call) || self.known.takes_arguments(&call)
            });
            if takes_the_rest {
                break;
            }
        }
    }

    fn cargo(&mut self, words: &[String], directory: Option<&str>) {
        let given = Arguments::of("cargo", words);
        let named = given.words();
        let Some(first) = named.first() else {
            return;
        };
        let alias = directory.map(|directory| {
            let at = Where::Upward(directory.to_owned());
            self.call_to(Runner::Cargo, Some(first), at)
        });
        if let Some(alias) = alias.filter(|alias| self.known.has(alias)) {
            self.reading.calls.push(alias);
            if let Some(does) = given.positionals.get(1).and_then(act_named_by) {
                self.act(does, &format!("cargo {first} {}", named[1]));
            }
        } else if matches!(*first, "run" | "r") {
            let program = CARGO_RUN_NAMES
                .iter()
                .filter_map(|flag| given.options.value(&[flag]));
            let passed_on = words
                .iter()
                .position(|word| word == "--")
                .and_then(|at| words.get(at + 1));
            match program
                .chain(passed_on.map(String::as_str))
                .find_map(|word| Some((names::act(word)?.0, word)))
            {
                Some((does, word)) => self.act(does, &format!("cargo run {word}")),
                None => self.reading.ran_unknown = true,
            }
        } else {
            self.tool("cargo", words);
        }
    }

    fn act(&mut self, does: Does, said: &str) {
        if self.is_a_dry_run {
            self.reading.ran_known = true;
            return;
        }
        self.reading.acts.push((does, said.to_owned()));
    }

    fn is(&mut self, kind: Kind, said: &str) {
        self.reading.ran_known = true;
        self.reading.kinds.push((kind, said.to_owned()));
    }

    fn means(&mut self, program: &str, rest: &[String]) -> bool {
        let program = paths::unversioned(program);
        let after_the_file = if RUN_A_FILE.contains(&program) {
            arguments::leading(rest, Takes::by(program)).1.len()
        } else {
            0
        };
        let flags: Vec<&str> = rest[..rest.len() - after_the_file]
            .iter()
            .map(String::as_str)
            .filter(|word| word.starts_with('-'))
            .map(|flag| flag.split('=').next().unwrap_or(flag))
            .collect();
        let given = Arguments::of(program, rest);
        match tools::meaning(program, &given.positionals, &flags) {
            Some((Meaning::Is(kind), said)) => self.is(kind, &said),
            Some((Meaning::Acts(does), said)) => self.act(does, &said),
            _ => return false,
        }
        true
    }

    fn tool(&mut self, program: &str, rest: &[String]) {
        let name = paths::file_name(program);
        let is_a_path = program.contains('/') && !program.contains("node_modules/");
        if !is_a_path {
            if self.means(name, rest) || tools::is_harmless(name) {
                return;
            }
            if tools::takes_file_names(name) {
                self.reading.ran_unknown = true;
                return;
            }
        }
        if PYTHONS.contains(&name) || RUN_A_FILE.contains(&name) {
            let (options, _) = arguments::leading(rest, Takes::by(name));
            if options.has(options_to_only_parse(name)) {
                self.reading.ran_known = true;
                return;
            }
            let named = Arguments::of(name, rest).words();
            let Some(file) = file_among(name, &named) else {
                self.reading.ran_unknown = true;
                return;
            };
            let at = rest.iter().position(|word| word == file).unwrap_or(0);
            return self.file(file, &rest[at + 1..]);
        }
        if is_a_path {
            return self.file(program, rest);
        }
        if let Some((does, _)) = names::act(paths::stem(name)) {
            self.act(does, name);
        } else if let Some((does, word)) = act_in(name, rest) {
            self.act(does, &format!("{name} {word}"));
        } else {
            self.reading.ran_unknown = true;
        }
    }

    fn file(&mut self, file: &str, rest: &[String]) {
        let stem = paths::stem(file);
        if self.means(stem, rest) {
            return;
        }
        if let Some((does, _)) = names::act(stem) {
            self.act(does, file);
        } else if let Some((does, word)) = act_in(file, rest) {
            self.act(does, &format!("{file} {word}"));
        } else {
            self.reading.ran_unknown = true;
            if let Some((kind, _)) = names::kind(stem) {
                self.reading.kinds.push((kind, file.to_owned()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::kind_of_check_run_by;
    use crate::Kind;

    #[test]
    fn a_command_is_a_check_by_its_program_or_by_the_script_it_names() {
        let table = [
            ("cargo test -p a", Some(Kind::Tests)),
            ("cargo +nightly clippy --workspace", Some(Kind::Lint)),
            ("uv run pytest -q", Some(Kind::Tests)),
            ("npx tsc --noEmit", Some(Kind::Types)),
            ("npm test", Some(Kind::Tests)),
            ("pnpm run lint", Some(Kind::Lint)),
            ("make check", Some(Kind::CannotTell)),
            ("sh scripts/test.sh", Some(Kind::Tests)),
            ("cargo test -- --list", None),
            ("cargo test --help", None),
            ("make -n check", None),
            ("make install", None),
            ("npm run start", None),
            ("grep FAILED test.log", None),
            ("cat test.log", None),
            ("tail -5 check.log", None),
            ("git log test", None),
            ("cargo publish", None),
        ];
        for (text, kind) in table {
            let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
            assert_eq!(kind_of_check_run_by(&words), kind, "{text}");
        }
    }
}
