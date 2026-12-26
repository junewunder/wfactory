use std::collections::BTreeSet;

use crate::arguments::Arguments;
use crate::tools::{self, Meaning};
use crate::{Called, Kind, paths};

const REWRITES: &[&str] = &["--fix", "--write", "--in-place", "--apply"];
const COMPARES: &[&str] = &[
    "--check",
    "--check-only",
    "--diff",
    "--list-different",
    "--dry-run",
];
const KEEPS_RUNNING: &[&str] = &["--watch", "--watchAll", "nodemon", "watchexec", "watch"];
const WATCH_BY_A_LETTER: &[&str] = &[
    "tsc",
    "vue-tsc",
    "pyright",
    "basedpyright",
    "vitest",
    "mocha",
    "ava",
    "rollup",
    "webpack",
    "tsdown",
];
const FIND_RUNS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];
const PASS_ON_OPTIONS_WITHOUT_DASHES: &[&str] = &["pnpm", "yarn", "bun", "just", "cargo"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effect {
    Rewrites,
    Compares,
    Prints,
    KeepsRunning,
}

struct Formatter {
    names: &'static [&'static str],
    without_a_flag: Effect,
    compares: &'static [&'static str],
    rewrites: &'static [&'static str],
}

const FORMATTERS: &[Formatter] = &[
    Formatter {
        names: &["prettier"],
        without_a_flag: Effect::Prints,
        compares: &["--check", "-c", "--list-different", "-l"],
        rewrites: &["-w"],
    },
    Formatter {
        names: &["oxfmt"],
        without_a_flag: Effect::Rewrites,
        compares: &["--check", "--list-different"],
        rewrites: &[],
    },
    Formatter {
        names: &["dprint"],
        without_a_flag: Effect::Rewrites,
        compares: &["check"],
        rewrites: &[],
    },
    Formatter {
        names: &["biome format"],
        without_a_flag: Effect::Compares,
        compares: &[],
        rewrites: &[],
    },
    Formatter {
        names: &["deno fmt", "cargo fmt", "rustfmt", "just --fmt"],
        without_a_flag: Effect::Rewrites,
        compares: &["--check"],
        rewrites: &[],
    },
    Formatter {
        names: &["taplo"],
        without_a_flag: Effect::Rewrites,
        compares: &["--check", "check", "lint", "validate"],
        rewrites: &[],
    },
    Formatter {
        names: &["ruff format", "black"],
        without_a_flag: Effect::Rewrites,
        compares: &["--check", "--diff"],
        rewrites: &[],
    },
    Formatter {
        names: &["isort"],
        without_a_flag: Effect::Rewrites,
        compares: &["--check", "--check-only", "-c", "--diff", "--df"],
        rewrites: &[],
    },
    Formatter {
        names: &["yapf"],
        without_a_flag: Effect::Prints,
        compares: &["--diff", "-d", "-dr", "-rd", "--quiet", "-q"],
        rewrites: &["-i", "-ir", "-ri"],
    },
    Formatter {
        names: &["gofmt", "gofumpt", "goimports"],
        without_a_flag: Effect::Prints,
        compares: &["-l", "-d"],
        rewrites: &["-w"],
    },
    Formatter {
        names: &["go fmt"],
        without_a_flag: Effect::Rewrites,
        compares: &["-n"],
        rewrites: &[],
    },
    Formatter {
        names: &["clang-format"],
        without_a_flag: Effect::Prints,
        compares: &["--dry-run", "-dry-run", "-n"],
        rewrites: &["-i"],
    },
    Formatter {
        names: &["shfmt"],
        without_a_flag: Effect::Prints,
        compares: &["--diff", "-d", "--list", "-l"],
        rewrites: &["-w"],
    },
    Formatter {
        names: &["terraform fmt"],
        without_a_flag: Effect::Rewrites,
        compares: &["-check", "--check", "-write=false", "--write=false"],
        rewrites: &[],
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub words: Vec<String>,
    pub calls: Vec<Called>,
}

impl Command {
    pub fn given(&self, more: &[String]) -> Command {
        Command {
            words: [&self.words, more].concat(),
            calls: self.calls.clone(),
        }
    }

    pub fn passes_on_to(&self, script: &str) -> Vec<String> {
        let Some((first, rest)) = self.words.split_first() else {
            return Vec::new();
        };
        let program = program_of(first);
        if matches!(program, "make" | "gmake") {
            return Vec::new();
        }
        if let Some(ends) = rest.iter().position(|word| word == "--") {
            return rest[ends + 1..].to_vec();
        }
        if !PASS_ON_OPTIONS_WITHOUT_DASHES.contains(&program) {
            return Vec::new();
        }
        let after = rest.iter().skip_while(|word| *word != script).skip(1);
        after
            .filter(|word| word.starts_with('-'))
            .cloned()
            .collect()
    }

    pub fn effects(&self) -> BTreeSet<Effect> {
        effects(&self.words)
    }
}

fn program_of(word: &str) -> &str {
    paths::stem(paths::unversioned(paths::file_name(word)))
}

fn effects(words: &[String]) -> BTreeSet<Effect> {
    let mut found = BTreeSet::new();
    let Some((first, rest)) = words.split_first() else {
        return found;
    };
    let program = program_of(first);
    if let Some(within) = run_within(program, rest) {
        return effects(within);
    }
    let has = |flags: &[&str]| rest.iter().any(|word| flags.contains(&word.as_str()));
    if KEEPS_RUNNING.contains(&program)
        || has(KEEPS_RUNNING)
        || (WATCH_BY_A_LETTER.contains(&program) && has(&["-w"]))
    {
        found.insert(Effect::KeepsRunning);
    }
    let formatter = formatter(program, rest);
    if has(REWRITES) || formatter.is_some_and(|formatter| has(formatter.rewrites)) {
        found.insert(Effect::Rewrites);
        return found;
    }
    match formatter {
        Some(formatter) if !has(formatter.compares) => {
            found.insert(formatter.without_a_flag);
        }
        None if !has(COMPARES) => {}
        _ => {
            found.insert(Effect::Compares);
        }
    }
    found
}

fn run_within<'a>(program: &str, rest: &'a [String]) -> Option<&'a [String]> {
    match program {
        "find" => {
            let at = rest
                .iter()
                .position(|word| FIND_RUNS.contains(&word.as_str()))?;
            Some(&rest[at + 1..])
        }
        "go" if rest.first().is_some_and(|word| word == "run") => Some(&rest[1..]),
        _ => None,
    }
}

fn formatter(program: &str, rest: &[String]) -> Option<&'static Formatter> {
    let flags: Vec<&str> = rest
        .iter()
        .map(String::as_str)
        .filter(|word| word.starts_with('-'))
        .collect();
    let given = Arguments::of(program, rest);
    let (meaning, tool) = tools::meaning(program, &given.positionals, &flags)?;
    if meaning != Meaning::Is(Kind::Format) {
        return None;
    }
    FORMATTERS
        .iter()
        .find(|formatter| formatter.names.contains(&tool.as_str()))
}

#[cfg(test)]
mod tests {
    use super::{Command, Effect, FORMATTERS, effects};
    use crate::{Kind, tools};

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_formatter_that_is_known_says_when_it_rewrites() {
        for tool in tools::of(Kind::Format) {
            let rows = FORMATTERS.iter().filter(|row| row.names.contains(&tool));
            assert_eq!(rows.count(), 1, "give {tool} one row in FORMATTERS");
        }
    }

    #[test]
    fn a_flag_means_what_the_program_it_is_given_to_reads_in_it() {
        use Effect::{Compares, KeepsRunning, Prints, Rewrites};
        let table: [(&str, &[Effect]); 41] = [
            ("cargo fmt", &[Rewrites]),
            ("cargo +nightly fmt --all -- --check", &[Compares]),
            ("rustfmt -l a.rs", &[Rewrites]),
            ("go fmt ./...", &[Rewrites]),
            ("ruff format .", &[Rewrites]),
            ("ruff format --diff .", &[Compares]),
            ("ruff check .", &[]),
            ("ruff check --fix .", &[Rewrites]),
            ("black -l 100 .", &[Rewrites]),
            ("black -l 100 --check .", &[Compares]),
            ("black@24 .", &[Rewrites]),
            ("isort -l 100 .", &[Rewrites]),
            ("isort -c .", &[Compares]),
            ("node_modules/.bin/prettier -c .", &[Compares]),
            ("prettier -l .", &[Compares]),
            ("prettier .", &[Prints]),
            ("prettier --check --write .", &[Rewrites]),
            ("gofmt -l .", &[Compares]),
            ("gofmt -l -w .", &[Rewrites]),
            ("go run mvdan.cc/gofumpt@v0.7.0 -w .", &[Rewrites]),
            ("find . -name *.go -exec gofmt -d {} +", &[Compares]),
            ("yapf -ir .", &[Rewrites]),
            ("yapf --diff --recursive .", &[Compares]),
            ("clang-format -i a.c", &[Rewrites]),
            ("shfmt -d .", &[Compares]),
            ("terraform fmt -check", &[Compares]),
            ("dprint check", &[Compares]),
            ("dprint fmt", &[Rewrites]),
            ("taplo lint", &[Compares]),
            ("biome format .", &[Compares]),
            ("biome format --write .", &[Rewrites]),
            ("just --fmt", &[Rewrites]),
            ("just --fmt --check", &[Compares]),
            ("./fmt.sh --check", &[Compares]),
            ("./fmt.sh -c", &[]),
            ("tsc -w", &[KeepsRunning]),
            ("vitest --watch", &[KeepsRunning]),
            ("npm run types -w web", &[]),
            ("npm run format:check -w web", &[]),
            ("jest -w 4", &[]),
            ("watchexec cargo test", &[KeepsRunning]),
        ];
        for (text, expected) in table {
            let found: Vec<Effect> = effects(&words(text)).into_iter().collect();
            assert_eq!(found, expected, "{text}");
        }
    }

    #[test]
    fn a_call_passes_on_only_the_arguments_its_runner_does_not_keep() {
        let table = [
            ("npm run fmt -- --check", "--check"),
            ("npm run fmt --check", ""),
            ("npm run fmt -w web", ""),
            ("pnpm -w run fmt --check", "--check"),
            ("yarn fmt --check", "--check"),
            ("just fmt lint", ""),
            ("just fmt --check", "--check"),
            ("make fmt -d", ""),
        ];
        for (text, passed) in table {
            let command = Command {
                words: words(text),
                calls: Vec::new(),
            };
            assert_eq!(command.passes_on_to("fmt"), words(passed), "{text}");
        }
    }
}
