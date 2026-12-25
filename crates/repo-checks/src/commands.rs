use crate::names;
use crate::paths;
use crate::shell::{self, Ran};
use crate::sources::Runner;
use crate::tools::{self, Meaning};
use crate::{Does, Kind};

const GO_BEFORE_A_COMMAND: &[&[&str]] = &[
    &["sudo"],
    &["env"],
    &["time"],
    &["exec"],
    &["command"],
    &["nohup"],
    &["xargs"],
    &["then"],
    &["do"],
    &["else"],
    &["elif"],
    &["if"],
    &["while"],
    &["until"],
    &["!"],
    &["{"],
    &["npx"],
    &["bunx"],
    &["cross-env"],
    &["cross-env-shell"],
    &["dotenv"],
    &["uvx"],
    &["pipx", "run"],
    &["uv", "run"],
    &["uv", "tool", "run"],
    &["poetry", "run"],
    &["pdm", "run"],
    &["pipenv", "run"],
    &["rye", "run"],
    &["coverage", "run"],
    &["bundle", "exec"],
    &["go", "tool"],
];
const PYTHONS: &[&str] = &["python", "python3", "python2"];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash"];
const RUN_A_FILE: &[&str] = &[
    "node", "bun", "deno", "tsx", "ts-node", "ruby", "perl", "php", "source", ".",
];
const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const TAKE_A_VALUE: &[&str] = &[
    "-C",
    "--cwd",
    "--dir",
    "--prefix",
    "--directory",
    "--manifest-path",
    "-n",
    "--namespace",
    "-f",
    "--file",
    "--project",
    "--profile",
    "--region",
    "--context",
    "--filter",
    "-F",
    "-c",
    "--git-dir",
    "--work-tree",
    "-r",
    "--require",
    "--import",
    "--loader",
    "-p",
    "--package",
    "--with",
    "--extra",
    "--group",
    "--python",
    "--names",
    "--prefix-colors",
];
const CARGO_RUN_NAMES: &[&str] = &["--bin", "--example", "-p", "--package"];
const DEEPEST: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Where {
    Upward(String),
    Here(String),
    Everywhere,
    Package(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    pub runner: Runner,
    pub name: String,
    pub at: Where,
}

pub trait Known {
    fn has(&self, call: &Call) -> bool;
    fn takes_arguments(&self, call: &Call) -> bool;
}

#[derive(Debug, Default)]
pub struct Reading {
    pub kinds: Vec<(Kind, String)>,
    pub acts: Vec<(Does, String)>,
    pub calls: Vec<Call>,
    pub ran_unknown: bool,
    pub ran_known: bool,
}

pub fn read(texts: &[String], directory: &str, known: &dyn Known) -> Reading {
    let mut reader = Reader {
        known,
        reading: Reading::default(),
    };
    for text in texts {
        reader.text(text, Some(directory), 0);
    }
    reader.reading
}

struct Reader<'a> {
    known: &'a dyn Known,
    reading: Reading,
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn positionals(words: &[String]) -> Vec<&str> {
    let mut found = Vec::new();
    let mut words = words.iter().map(String::as_str);
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        if TAKE_A_VALUE.contains(&word) {
            words.next();
        } else if !word.starts_with(['-', '+', '>', '<']) && !word.contains(">&") {
            found.push(word);
        }
    }
    found
}

fn after_flags(words: &[String]) -> &[String] {
    let mut rest = words;
    while let [first, after @ ..] = rest {
        if first == "--" {
            return after;
        }
        if TAKE_A_VALUE.contains(&first.as_str()) && first != "-r" {
            rest = after.get(1..).unwrap_or(&[]);
        } else if first.starts_with('-') || is_assignment(first) {
            rest = after;
        } else {
            break;
        }
    }
    rest
}

fn without_what_goes_before(mut words: &[String]) -> &[String] {
    loop {
        let Some(first) = words.first() else {
            return words;
        };
        let program = paths::file_name(first);
        if is_assignment(first) {
            words = &words[1..];
        } else if let Some(before) = GO_BEFORE_A_COMMAND.iter().find(|before| {
            before.first() == Some(&program)
                && words.len() >= before.len()
                && words[1..].iter().zip(&before[1..]).all(|(a, b)| a == b)
        }) {
            let given = &words[before.len()..];
            words = match given.iter().position(|word| word == "--") {
                Some(ends) if program == "dotenv" => &given[ends + 1..],
                _ => after_flags(given),
            };
        } else if program == "timeout" {
            words = after_flags(&words[1..]).get(1..).unwrap_or(&[]);
        } else if PYTHONS.contains(&program) && words.get(1).is_some_and(|flag| flag == "-m") {
            words = &words[2..];
        } else {
            return words;
        }
    }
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

impl Reader<'_> {
    fn text(&mut self, text: &str, directory: Option<&str>, depth: usize) {
        if depth > DEEPEST {
            self.reading.ran_unknown = true;
            return;
        }
        for Ran { words, directory } in shell::commands(text, directory) {
            self.command(&words, directory.as_deref(), depth);
        }
    }

    fn command(&mut self, words: &[String], directory: Option<&str>, depth: usize) {
        let words = without_what_goes_before(words);
        let Some((first, rest)) = words.split_first() else {
            return;
        };
        let program = paths::file_name(first);
        if words
            .iter()
            .any(|word| word == "--dry-run" || word.starts_with("--dry-run="))
        {
            self.reading.ran_known = true;
            return;
        }
        if SHELLS.contains(&program)
            && let Some(at) = rest
                .iter()
                .position(|flag| flag.starts_with('-') && flag.ends_with('c'))
        {
            if let Some(text) = rest.get(at + 1) {
                self.text(text, directory, depth + 1);
            }
            return;
        }
        if PACKAGE_MANAGERS.contains(&program) {
            return self.package_manager(program, rest, directory, depth);
        }
        match program {
            "concurrently" => {
                for text in positionals(rest) {
                    match text.strip_prefix("npm:") {
                        Some(name) => self.script(name, directory),
                        None => self.text(text, directory, depth + 1),
                    }
                }
            }
            "npm-run-all" | "npm-run-all2" | "run-s" | "run-p" => {
                for name in positionals(rest) {
                    let name = name.split_whitespace().next().unwrap_or(name);
                    self.script(name, directory);
                }
            }
            "turbo" | "lerna" if positionals(rest).first() == Some(&"run") => {
                for name in &positionals(rest)[1..] {
                    self.call(Runner::Package, name, Some(Where::Everywhere));
                }
            }
            "nx" if positionals(rest).first() == Some(&"run-many") => {
                let targets = value_of(rest, &["-t", "--target", "--targets"]);
                for name in targets.into_iter().flat_map(|names| names.split(',')) {
                    self.call(Runner::Package, name, Some(Where::Everywhere));
                }
            }
            "make" | "gmake" => self.make(rest, directory),
            "just" if !rest.iter().any(|flag| flag == "--fmt") => self.just(rest, directory),
            "cargo" => self.cargo(rest, directory),
            _ => self.tool(first, rest),
        }
    }

    fn call(&mut self, runner: Runner, name: &str, at: Option<Where>) {
        let call = at.map(|at| Call {
            runner,
            name: name.to_owned(),
            at,
        });
        match call {
            Some(call) if self.known.has(&call) => self.reading.calls.push(call),
            _ => match names::act(name) {
                Some((does, _)) => self.reading.acts.push((does, name.to_owned())),
                None => self.reading.ran_unknown = true,
            },
        }
    }

    fn script(&mut self, name: &str, directory: Option<&str>) {
        let at = directory.map(|directory| Where::Upward(directory.to_owned()));
        self.call(Runner::Package, name, at);
    }

    fn package_manager(
        &mut self,
        manager: &str,
        words: &[String],
        directory: Option<&str>,
        depth: usize,
    ) {
        let mut at = directory.map(|directory| Where::Upward(directory.to_owned()));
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
                        .map(Where::Upward);
                    rest = past_the_value;
                }
                "--filter" | "-F" => {
                    at = value.map(|name| Where::Package(name.to_owned()));
                    rest = past_the_value;
                }
                "--workspace" | "-w" if manager == "npm" => {
                    at = value.map(|name| Where::Package(name.to_owned()));
                    rest = past_the_value;
                }
                "-w" | "--workspace-root" => {
                    at = Some(Where::Upward(String::from(paths::TOP)));
                    rest = after;
                }
                "-r" | "--recursive" | "--workspaces" | "-ws" => {
                    at = Some(Where::Everywhere);
                    rest = after;
                }
                "workspace" if manager == "yarn" => {
                    at = after.first().map(|name| Where::Package(name.clone()));
                    rest = after.get(1..).unwrap_or(&[]);
                }
                "workspaces" if manager == "yarn" => {
                    at = Some(Where::Everywhere);
                    rest = after
                        .iter()
                        .position(|word| word == "run")
                        .map_or(&[], |run| &after[run..]);
                }
                "run" | "run-script" if !runs => {
                    runs = true;
                    rest = after;
                }
                flag if flag.starts_with('-') => rest = after,
                _ => break,
            }
        }
        let options = rest
            .iter()
            .position(|word| word == "--")
            .map_or(rest, |ends| &rest[..ends]);
        if let Some(late) = value_of(options, &["--prefix", "--cwd"]) {
            at = directory
                .and_then(|from| paths::joined(from, late))
                .map(Where::Upward);
        } else if let Some(late) = value_of(options, &["--workspace", "-w"])
            && manager == "npm"
        {
            at = Some(Where::Package(late.to_owned()));
        } else if manager == "npm" && options.iter().any(|word| word == "--workspaces") {
            at = Some(Where::Everywhere);
        }
        let Some((first, after)) = rest.split_first() else {
            if manager == "yarn" && !runs {
                self.act(Does::Installs, "yarn");
            }
            return;
        };
        let said = format!("{manager} {first}");
        match first.as_str() {
            name if runs => {
                let is_a_script = at.clone().is_some_and(|at| {
                    self.known.has(&Call {
                        runner: Runner::Package,
                        name: name.to_owned(),
                        at,
                    })
                });
                if manager != "npm" && !is_a_script && names::act(name).is_none() {
                    self.command(rest, directory, depth);
                } else {
                    self.call(Runner::Package, name, at);
                }
            }
            "exec" | "x" | "dlx" => {
                let command = after_flags(after);
                if depth <= DEEPEST {
                    self.command(command, directory, depth + 1);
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
            "test" | "t" | "tst" => self.call(Runner::Package, "test", at),
            "start" => self.call(Runner::Package, "start", at),
            "audit" => self.is(Kind::Lint, &said),
            _ if manager == "npm" => self.reading.ran_unknown = true,
            name => {
                let call = at.map(|at| Call {
                    runner: Runner::Package,
                    name: name.to_owned(),
                    at,
                });
                match call {
                    Some(call) if self.known.has(&call) => self.reading.calls.push(call),
                    _ if name == "deploy" => self.act(Does::Deploys, &said),
                    _ if manager == "bun" => self.tool(manager, rest),
                    _ if depth <= DEEPEST => self.command(rest, directory, depth + 1),
                    _ => self.reading.ran_unknown = true,
                }
            }
        }
    }

    fn make(&mut self, words: &[String], directory: Option<&str>) {
        let to = value_of(words, &["-C", "--directory"]);
        let at = match to {
            Some(to) => directory.and_then(|from| paths::joined(from, to)),
            None if value_of(words, &["-f", "--file", "--makefile"]).is_some() => None,
            None => directory.map(str::to_owned),
        };
        let targets = positionals(words);
        for target in targets.into_iter().filter(|word| !is_assignment(word)) {
            self.call(Runner::Make, target, at.clone().map(Where::Here));
        }
        self.reading.ran_unknown |= self.reading.calls.is_empty();
    }

    fn just(&mut self, words: &[String], directory: Option<&str>) {
        let to = value_of(words, &["-d", "--working-directory"]);
        let at = match to {
            Some(to) => directory.and_then(|from| paths::joined(from, to)),
            None if value_of(words, &["-f", "--justfile"]).is_some() => None,
            None => directory.map(str::to_owned),
        }
        .map(Where::Upward);
        let mut named = positionals(words).into_iter();
        while let Some(name) = named.find(|word| !is_assignment(word)) {
            self.call(Runner::Just, name, at.clone());
            let takes_the_rest = at.clone().is_none_or(|at| {
                let call = Call {
                    runner: Runner::Just,
                    name: name.to_owned(),
                    at,
                };
                !self.known.has(&call) || self.known.takes_arguments(&call)
            });
            if takes_the_rest {
                break;
            }
        }
        self.reading.ran_unknown |= self.reading.calls.is_empty();
    }

    fn cargo(&mut self, words: &[String], directory: Option<&str>) {
        let named = positionals(words);
        let Some(first) = named.first() else {
            return;
        };
        let alias = directory.map(|directory| Call {
            runner: Runner::Cargo,
            name: (*first).to_owned(),
            at: Where::Upward(directory.to_owned()),
        });
        if let Some(alias) = alias.filter(|alias| self.known.has(alias)) {
            self.reading.calls.push(alias);
            if let Some((does, _)) = named.get(1).and_then(|word| names::act(word)) {
                self.act(does, &format!("cargo {first} {}", named[1]));
            }
        } else if matches!(*first, "run" | "r") {
            let program = CARGO_RUN_NAMES
                .iter()
                .filter_map(|flag| value_of(words, &[flag]));
            let given = words
                .iter()
                .position(|word| word == "--")
                .and_then(|at| words.get(at + 1));
            match program
                .chain(given.map(String::as_str))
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
        self.reading.acts.push((does, said.to_owned()));
    }

    fn is(&mut self, kind: Kind, said: &str) {
        self.reading.ran_known = true;
        self.reading.kinds.push((kind, said.to_owned()));
    }

    fn means(&mut self, program: &str, rest: &[String]) -> bool {
        let flags: Vec<&str> = rest
            .iter()
            .map(String::as_str)
            .filter(|word| word.starts_with('-'))
            .map(|flag| flag.split('=').next().unwrap_or(flag))
            .collect();
        let program = match program.split_once('@') {
            Some((name, _)) if !name.is_empty() => name,
            _ => program,
        };
        match tools::meaning(program, &positionals(rest), &flags) {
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
        let runs_a_file =
            SHELLS.contains(&name) || PYTHONS.contains(&name) || RUN_A_FILE.contains(&name);
        if runs_a_file {
            let named = positionals(rest);
            let Some(file) = named.iter().find(|word| **word != "run") else {
                self.reading.ran_unknown = true;
                return;
            };
            let at = rest.iter().position(|word| word == file).unwrap_or(0);
            return self.file(file, &rest[at + 1..]);
        }
        if is_a_path {
            return self.file(program, rest);
        }
        let named = positionals(rest);
        let looked_at = if named.first() == Some(&"run") { 2 } else { 1 };
        let said = std::iter::once(name)
            .chain(named.into_iter().take(looked_at))
            .find_map(|word| Some((names::act(paths::stem(word))?.0, word)));
        match said {
            Some((does, word)) if word == name => self.act(does, name),
            Some((does, word)) => self.act(does, &format!("{name} {word}")),
            None => self.reading.ran_unknown = true,
        }
    }

    fn file(&mut self, file: &str, rest: &[String]) {
        let stem = paths::stem(file);
        if self.means(stem, rest) {
            return;
        }
        if let Some((does, _)) = names::act(stem) {
            self.act(does, file);
        } else if let Some((does, word)) = positionals(rest)
            .first()
            .and_then(|word| Some((names::act(word)?.0, *word)))
        {
            self.act(does, &format!("{file} {word}"));
        } else {
            self.reading.ran_unknown = true;
            if let Some((kind, _)) = names::kind(stem) {
                self.reading.kinds.push((kind, file.to_owned()));
            }
        }
    }
}
