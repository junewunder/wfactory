use std::collections::BTreeSet;
use std::ops::Range;

use crate::test_items::{Word, regions, words};

const NAMES_THE_PACKAGE: [&str; 2] = ["\"CARGO_MANIFEST_DIR\"", "\"CARGO_MANIFEST_PATH\""];
const NAMES_THE_CHECKOUT: &str = "\"WFACTORY_CHECKOUT\"";
const NAMES_THE_BUILD_FOLDER: &str = "\"CARGO_TARGET_TMPDIR\"";
const NAMES_THE_RUNNING_PROGRAM: &str = "current_exe";
const WRITTEN_BY_A_BUILD_SCRIPT: &str = "\"OUT_DIR\"";
const READ_WHEN_COMPILED: [&str; 2] = ["env", "option_env"];
const NAMES_A_BUILT_PROGRAM: &str = "\"CARGO_BIN_EXE_";
const FINDS_THE_CHECKOUT: [&str; 2] = ["--show-cdup", "--show-toplevel"];
const GOES_UP: [&str; 5] = [
    "ancestors",
    "parent",
    "pop",
    "set_file_name",
    "with_file_name",
];
const READ_BY_THE_COMPILER: [&str; 3] = ["include", "include_bytes", "include_str"];
const ONLY_LOOKS_AT_TEXT: [&str; 10] = [
    "contains",
    "ends_with",
    "find",
    "replace",
    "split",
    "split_once",
    "starts_with",
    "strip_prefix",
    "strip_suffix",
    "trim_start_matches",
];
const LOOKS_FOR_A_CHECKOUT: [&str; 3] = ["\"git\"", "\"cargo\"", "\"CARGO\""];
const SAYS_WHERE: [&str; 4] = [
    "\"-C\"",
    "\"--git-dir",
    "\"--manifest-path",
    "\"--work-tree",
];
const STARTS_WHAT_IT_IS_GIVEN: &str = "command_in_world";
const RETURNS_A_PATH: [&str; 5] = ["OsString", "Path", "PathBuf", "String", "str"];
const ENDS_A_PATH: [char; 13] = [
    '"', '\'', '`', '=', ';', ':', ',', '|', '<', '>', '&', '\\', '#',
];
const UNKNOWN_UNTIL_IT_RUNS: [char; 7] = ['$', '{', '}', '(', ')', '*', '~'];

pub fn finds_the_checkout(text: &str) -> Option<&'static str> {
    FINDS_THE_CHECKOUT
        .into_iter()
        .find(|finds| text.contains(finds))
}

pub struct Place(pub Vec<String>);

impl Place {
    pub fn left_by(&self, text: &str, counts_an_unknown_start: bool) -> Option<String> {
        let mut text = text.to_owned();
        for escape in ["\\n", "\\r", "\\t"] {
            text = text.replace(escape, " ");
        }
        text.split(|c: char| c.is_whitespace() || ENDS_A_PATH.contains(&c))
            .find(|path| self.is_left_by(path, counts_an_unknown_start))
            .map(String::from)
    }

    fn is_left_by(&self, path: &str, counts_an_unknown_start: bool) -> bool {
        let parts: Vec<&str> = path.split('/').collect();
        let is_elsewhere = path.starts_with('/') && parts.get(1) != Some(&"..");
        if is_elsewhere || !parts.contains(&"..") {
            return false;
        }
        let mut at: Vec<&str> = self.0.iter().map(String::as_str).collect();
        let mut start_is_known = true;
        for part in parts {
            match part {
                "" | "." => {}
                ".." if !start_is_known => return counts_an_unknown_start,
                ".." => {
                    if at.pop().is_none() {
                        return true;
                    }
                }
                _ if part.contains(UNKNOWN_UNTIL_IT_RUNS) => start_is_known = false,
                _ => at.push(part),
            }
        }
        !at.starts_with(&self.0.iter().map(String::as_str).collect::<Vec<_>>())
    }
}

#[derive(Debug, Clone)]
pub struct Found {
    pub line: usize,
    pub how: String,
}

#[derive(Debug, Default)]
pub struct Source {
    linked: bool,
    climbing: Vec<Found>,
    names_its_own_package_at: Option<usize>,
    reaches: Vec<Found>,
    pub looks_around: Option<Found>,
    pub starts_a_program_here: bool,
    pub goes_up_at: Option<usize>,
    pub helpers_that_name_a_folder: BTreeSet<String>,
    pub starts_programs_in: Vec<Given>,
    pub names: BTreeSet<String>,
    pub modules: Vec<Module>,
}

#[derive(Debug)]
pub struct Given {
    pub line: usize,
    pub names: BTreeSet<String>,
}

#[derive(Debug)]
pub struct Module {
    pub name: String,
    pub at: Option<String>,
}

impl Source {
    pub fn of_a_test(text: &str, libraries: &BTreeSet<String>) -> Source {
        Source::read(text, false, libraries)
    }

    pub fn of_a_linked_part(text: &str, libraries: &BTreeSet<String>) -> Source {
        Source::read(text, true, libraries)
    }

    fn read(text: &str, linked: bool, libraries: &BTreeSet<String>) -> Source {
        let code = Code {
            text,
            words: compiled(text, linked),
        };
        let goes_up = code.first(0..code.words.len(), |at| code.goes_up(at));
        let mut found = Source {
            linked,
            goes_up_at: goes_up.map(|at| code.words[at].line_in(text)),
            names: (0..code.words.len())
                .filter(|at| {
                    libraries.contains(code.words[*at].text)
                        || goes_up.is_some() && code.uses_an_item(*at)
                })
                .map(|at| code.words[at].text.to_owned())
                .collect(),
            modules: code.modules(),
            ..Source::default()
        };
        code.paths_named(&mut found);
        code.ways_up(&mut found);
        code.programs_started(&mut found);
        if !linked {
            code.shell_commands_that_find_the_checkout(&mut found);
        }
        found
    }

    pub fn way_out_of(&self, place: &Place, is_of_the_same_package: bool) -> Option<Found> {
        let climbs = self.climbing.iter().find_map(|named| {
            let path = place.left_by(&named.how, !self.linked)?;
            Some(Found {
                line: named.line,
                how: format!("names {path}"),
            })
        });
        let names_another = self
            .names_its_own_package_at
            .filter(|_| !is_of_the_same_package)
            .map(|line| Found {
                line,
                how: String::from("names the folder of a package that is not the test's"),
            });
        climbs
            .or(names_another)
            .or_else(|| self.reaches.first().cloned())
    }
}

fn compiled(text: &str, linked: bool) -> Vec<Word<'_>> {
    let regions = regions(text);
    let names_a_file = |region: &Range<usize>| {
        words(&text[region.clone()])
            .iter()
            .any(|word| word.text == "path")
    };
    let left_out: Vec<Range<usize>> = if linked {
        regions.tests
    } else {
        regions
            .attributes
            .into_iter()
            .filter(names_a_file)
            .collect()
    };
    let mut kept = Vec::new();
    let mut words = words(text)
        .into_iter()
        .filter(|word| !left_out.iter().any(|region| word.starts_in(region)))
        .peekable();
    while let Some(word) = words.next() {
        let is_read_by_the_compiler = READ_BY_THE_COMPILER.contains(&word.text)
            && words.peek().is_some_and(|next| next.text == "!");
        if is_read_by_the_compiler {
            words
                .by_ref()
                .find(|word| [")", "]", "}"].contains(&word.text));
        } else {
            kept.push(word);
        }
    }
    kept
}

fn is_a_text_to_write(literal: &str) -> bool {
    literal.contains(char::is_whitespace) || literal.contains("\\n")
}

struct Function<'a> {
    name: &'a str,
    signature: Range<usize>,
    body: Range<usize>,
}

struct Code<'a> {
    text: &'a str,
    words: Vec<Word<'a>>,
}

impl<'a> Code<'a> {
    fn is(&self, at: usize, text: &str) -> bool {
        self.words.get(at).is_some_and(|word| word.text == text)
    }

    fn found(&self, at: usize, how: impl Into<String>) -> Found {
        Found {
            line: self.words[at].line_in(self.text),
            how: how.into(),
        }
    }

    fn first(&self, within: Range<usize>, is: impl Fn(usize) -> bool) -> Option<usize> {
        within.into_iter().find(|at| is(*at))
    }

    fn is_literal(&self, at: usize) -> bool {
        self.words
            .get(at)
            .is_some_and(|word| word.text.contains('"'))
    }

    fn begins_with_one_of(&self, at: usize, starts: &[&str]) -> bool {
        starts
            .iter()
            .any(|start| self.words[at].text.starts_with(start))
    }

    fn is_called(&self, at: usize, name: &str) -> bool {
        self.is(at, name) && self.is(at + 1, "(")
    }

    fn uses_an_item(&self, at: usize) -> bool {
        let is_a_constant = self.words[at].text.starts_with(char::is_uppercase);
        let is_handed_on = at > 0 && self.is(at - 1, "(") && self.is(at + 1, ")");
        let is_in_a_module = at > 1 && self.is(at - 1, ":") && self.is(at - 2, ":");
        is_a_constant || is_handed_on || is_in_a_module || self.is(at + 1, "(")
    }

    fn goes_up(&self, at: usize) -> bool {
        self.is(at, "ParentDir")
            || (at > 0
                && self.is(at - 1, ".")
                && GOES_UP.iter().any(|name| self.is_called(at, name)))
    }

    fn names_the_package(&self, at: usize) -> bool {
        self.begins_with_one_of(at, &NAMES_THE_PACKAGE)
    }

    fn names_a_folder_of_the_checkout(&self, at: usize) -> bool {
        self.names_the_package(at)
            || self.is(at, NAMES_THE_BUILD_FOLDER)
            || self.is(at, NAMES_THE_RUNNING_PROGRAM)
    }

    fn names_what_a_build_script_wrote(&self, at: usize) -> bool {
        self.is(at, WRITTEN_BY_A_BUILD_SCRIPT)
            && at >= 3
            && self.is(at - 2, "!")
            && READ_WHEN_COMPILED.contains(&self.words[at - 3].text)
    }

    fn says_where(&self, at: usize) -> Option<Range<usize>> {
        if self.is_called(at, "current_dir") && !self.is(at + 2, ")") {
            return Some(at + 2..self.closes(at + 1));
        }
        self.begins_with_one_of(at, &SAYS_WHERE)
            .then(|| at..self.next_outside_brackets(at, &[";", "}"]))
    }

    fn closes(&self, opens: usize) -> usize {
        let mut depth = 0usize;
        for (at, word) in self.words.iter().enumerate().skip(opens) {
            match word.text {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return at;
                    }
                }
                _ => {}
            }
        }
        self.words.len()
    }

    fn next_outside_brackets(&self, from: usize, ends: &[&str]) -> usize {
        let mut at = from;
        while at < self.words.len() && !ends.contains(&self.words[at].text) {
            at = match self.words[at].text {
                "(" | "[" | "{" => self.closes(at) + 1,
                _ => at + 1,
            };
        }
        at.min(self.words.len())
    }

    fn modules(&self) -> Vec<Module> {
        let mut modules = Vec::new();
        for at in 0..self.words.len() {
            if self.is(at, "mod") && self.is(at + 2, ";") {
                let before = self.words[..at].iter().map(|word| word.text);
                let before: Vec<&str> = before
                    .rev()
                    .take_while(|word| ![";", "}", "{"].contains(word))
                    .collect();
                let named = before
                    .windows(3)
                    .find(|three| three[2] == "path" && three[1] == "=");
                modules.push(Module {
                    name: self.words[at + 1].text.trim_start_matches("r#").to_owned(),
                    at: named.map(|three| three[0].trim_matches('"').to_owned()),
                });
            }
        }
        modules
    }

    fn functions(&self) -> Vec<Function<'a>> {
        (0..self.words.len())
            .filter(|at| self.is(*at, "fn") && !self.is(at + 1, "("))
            .filter_map(|at| {
                let opens = self.next_outside_brackets(at, &["{", ";"]);
                self.is(opens, "{").then(|| Function {
                    name: self.words[at + 1].text,
                    signature: at..opens,
                    body: opens..self.closes(opens),
                })
            })
            .collect()
    }

    fn only_compares(&self, at: usize) -> bool {
        let literal = self.words[at].text.trim_matches('"');
        if !literal
            .trim_matches('/')
            .split('/')
            .all(|part| part == "..")
        {
            return false;
        }
        let before = |back: usize, text: &str| at >= back && self.is(at - back, text);
        let is_compared = before(1, "=") && (before(2, "=") || before(2, "!"));
        let is_a_pattern = before(1, "|") || self.is(at + 1, "|");
        let is_looked_for =
            before(1, "(") && at >= 2 && ONLY_LOOKS_AT_TEXT.contains(&self.words[at - 2].text);
        is_compared || is_a_pattern || is_looked_for
    }

    fn paths_named(&self, found: &mut Source) {
        for at in 0..self.words.len() {
            let is_file_macro = self.is(at, "file") && self.is(at + 1, "!") && self.is(at + 2, "(");
            if self.is(at, NAMES_THE_CHECKOUT) || is_file_macro {
                found
                    .reaches
                    .push(self.found(at, "names a path from the checkout's root"));
            } else if self.names_what_a_build_script_wrote(at) {
                found
                    .reaches
                    .push(self.found(at, "names the folder a build script writes to"));
            } else if self.names_the_package(at) {
                let line = self.words[at].line_in(self.text);
                found.names_its_own_package_at.get_or_insert(line);
            } else if self.is_literal(at)
                && self.words[at].text.contains("..")
                && !self.only_compares(at)
                && !(at >= 2 && self.is(at - 2, "path") && self.is(at - 1, "="))
                && !(found.linked && is_a_text_to_write(self.words[at].text))
            {
                found.climbing.push(self.found(at, self.words[at].text));
            }
        }
    }

    fn ways_up(&self, found: &mut Source) {
        found.helpers_that_name_a_folder = self.helpers_that_name_a_folder();

        let all = 0..self.words.len();
        let up = self.first(all.clone(), |at| self.goes_up(at));
        let Some(up) = up else { return };
        let names_a_folder = |at| self.names_a_folder_of_the_checkout(at);
        if let Some(named) = self.first(all.clone(), names_a_folder) {
            let named = self.words[named].text.trim_matches('"');
            let how = format!("goes up from a folder, in a file that names {named}");
            found.reaches.push(self.found(up, how));
        }
        let asks_where_it_is = self.first(all, |at| {
            self.is_called(at, "current_dir") && self.is(at + 2, ")")
        });
        if asks_where_it_is.is_some() {
            let looks = self.found(
                up,
                "goes up from a folder, in a file that asks for the current one",
            );
            if found.linked {
                found.looks_around = Some(looks);
            } else {
                found.reaches.push(looks);
            }
        }
        let programs = self.names_given_a_built_program();
        found.reaches.extend(
            (0..self.words.len())
                .filter(|at| self.goes_up(*at))
                .filter(|at| {
                    self.first(self.goes_up_from(*at), |at| {
                        self.names_a_built_program(at) || programs.contains(&self.words[at].text)
                    })
                    .is_some()
                })
                .map(|at| self.found(at, "goes up from the folder of a built program")),
        );
    }

    fn helpers_that_name_a_folder(&self) -> BTreeSet<String> {
        let returns_a_path = |function: &Function<'_>| {
            self.first(function.signature.clone(), |at| {
                self.is(at, ">") && self.is(at.saturating_sub(1), "-")
            })
            .is_some_and(|arrow| {
                self.words[arrow..function.signature.end]
                    .iter()
                    .any(|word| RETURNS_A_PATH.contains(&word.text))
            })
        };
        let of_functions = self
            .functions()
            .into_iter()
            .filter(returns_a_path)
            .map(|function| (function.name, function.body));
        let of_constants = (0..self.words.len())
            .filter(|at| (self.is(*at, "const") || self.is(*at, "static")) && self.is(at + 2, ":"))
            .map(|at| {
                let ends = self.next_outside_brackets(at, &[";"]);
                (self.words[at + 1].text, at + 2..ends)
            });
        let mut others: Vec<(&str, Range<usize>)> = of_functions.chain(of_constants).collect();
        let mut helpers = BTreeSet::new();
        loop {
            let (more, rest): (Vec<_>, Vec<_>) = others.into_iter().partition(|(_, given)| {
                self.first(given.clone(), |at| {
                    self.names_a_folder_of_the_checkout(at) || helpers.contains(self.words[at].text)
                })
                .is_some()
            });
            if more.is_empty() {
                return helpers;
            }
            helpers.extend(more.into_iter().map(|(name, _)| name.to_owned()));
            others = rest;
        }
    }

    fn names_a_built_program(&self, at: usize) -> bool {
        self.words[at].text.starts_with(NAMES_A_BUILT_PROGRAM)
    }

    fn names_given_a_built_program(&self) -> BTreeSet<&'a str> {
        if !self.text.contains(NAMES_A_BUILT_PROGRAM) {
            return BTreeSet::new();
        }
        (0..self.words.len())
            .filter(|at| {
                ["const", "let", "static"]
                    .iter()
                    .any(|word| self.is(*at, word))
            })
            .filter(|at| {
                let ends = self.next_outside_brackets(*at, &[";"]);
                self.first(*at..ends, |at| self.names_a_built_program(at))
                    .is_some()
            })
            .filter_map(|at| {
                let name = at + 1 + usize::from(self.is(at + 1, "mut"));
                self.words.get(name).map(|word| word.text)
            })
            .collect()
    }

    fn goes_up_from(&self, called: usize) -> Range<usize> {
        let mut start = called;
        while start > 0 {
            let before = start - 1;
            start = match self.words[before].text {
                ")" | "]" => self.opens(before),
                "." | ":" | "?" | "!" => before,
                name if name.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                    && [".", ":", "(", "!", "?", "["]
                        .iter()
                        .any(|joins| self.is(start, joins)) =>
                {
                    before
                }
                _ => break,
            };
        }
        start..called
    }

    fn opens(&self, closes: usize) -> usize {
        let mut depth = 0usize;
        for at in (0..=closes).rev() {
            match self.words[at].text {
                ")" | "]" | "}" => depth += 1,
                "(" | "[" | "{" => {
                    depth -= 1;
                    if depth == 0 {
                        return at;
                    }
                }
                _ => {}
            }
        }
        0
    }

    fn programs_started(&self, found: &mut Source) {
        for function in self.functions() {
            let mut told_where = 0usize;
            let mut started = 0usize;
            let mut looking = Vec::new();
            for at in function.body.clone() {
                if let Some(given) = self.says_where(at) {
                    told_where += 1;
                    let names_a_folder = |at| self.names_a_folder_of_the_checkout(at);
                    if self.first(given.clone(), names_a_folder).is_some() {
                        let how = "starts a program in a folder of the checkout, from where it can look up";
                        found.reaches.push(self.found(at, how));
                    }
                    found.starts_programs_in.push(Given {
                        line: self.words[at].line_in(self.text),
                        names: self.words[given]
                            .iter()
                            .map(|word| word.text.to_owned())
                            .collect(),
                    });
                } else if self.is_called(at, STARTS_WHAT_IT_IS_GIVEN) {
                    started += 1;
                } else if self.is_called(at, "new") && at >= 3 && self.is(at - 3, "Command") {
                    let program = at + 2..self.closes(at + 1);
                    let looks = self.first(program, |at| {
                        LOOKS_FOR_A_CHECKOUT.iter().any(|name| self.is(at, name))
                    });
                    if looks.is_some() {
                        looking.push(at);
                    }
                    started += usize::from(looks.is_some() || !self.is_literal(at + 2));
                }
            }
            found.starts_a_program_here |= started > told_where;
            if let Some(at) = looking.get(told_where) {
                let looks = self.found(*at, "starts git or cargo and does not say where");
                if found.linked {
                    found.looks_around.get_or_insert(looks);
                } else {
                    found.reaches.push(looks);
                }
            }
        }
    }

    fn shell_commands_that_find_the_checkout(&self, found: &mut Source) {
        for at in 0..self.words.len() {
            let text = self.words[at].text;
            let Some(finds) = finds_the_checkout(text) else {
                continue;
            };
            if !self.is_literal(at) || !is_a_text_to_write(text) {
                continue;
            }
            let starts = (0..at)
                .rev()
                .find(|at| [";", "{", "}"].contains(&self.words[*at].text))
                .map_or(0, |before| before + 1);
            let ends = self.next_outside_brackets(at, &[";", "}"]);
            if self
                .first(starts..ends, |at| self.says_where(at).is_some())
                .is_none()
            {
                found
                    .reaches
                    .push(self.found(at, format!("names {finds} in a command")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of_a_test(text: &str) -> Source {
        Source::of_a_test(text, &BTreeSet::new())
    }

    fn of_a_linked_part(text: &str) -> Source {
        Source::of_a_linked_part(text, &BTreeSet::new())
    }

    fn way_out(source: &Source) -> Option<String> {
        let place = Place(vec!["crates".into(), "door".into()]);
        Some(source.way_out_of(&place, !source.linked)?.how)
    }

    #[test]
    fn every_way_out_of_the_package_a_test_can_write_is_found() {
        for source in [
            r#"fn a() { read("../../README.md"); }"#,
            r#"fn a() { read(concat!(env!("CARGO_MANIFEST_DIR"), "/../lock/key.txt")); }"#,
            r#"fn a() { package().join("tests/../../lock"); }"#,
            r#"fn a() { package().join(".."); }"#,
            r##"fn a() { sh(r#"cat "$HOME" ../key"#); }"##,
            r#"fn a() { git(&["--git-dir=../../.git", "log"]); }"#,
            r#"fn a() { sh("cd x\n../key"); }"#,
            r#"fn a() { read(format!("{here}/../key")); }"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2); }"#,
            r#"fn a() { let mut at = PathBuf::from(var("CARGO_MANIFEST_DIR")); at.pop(); }"#,
            r#"fn a() { let here = std::env::current_dir().unwrap(); here.parent(); }"#,
            r#"fn a() { Path::new(env!("CARGO_BIN_EXE_door")).parent(); }"#,
            r#"fn a() { let door = Path::new(env!("CARGO_BIN_EXE_door")); door.parent(); }"#,
            r#"const DOOR: &str = env!("CARGO_BIN_EXE_door"); fn a() { Path::new(DOOR).parent(); }"#,
            r#"fn a() { Command::new("git").args(["log"]).output(); }"#,
            r#"fn a() { Command::new(var_os("CARGO").unwrap()).arg("metadata"); }"#,
            r#"fn a() { Command::new(DOOR).current_dir(env!("CARGO_MANIFEST_DIR")); }"#,
            r#"fn a() { Command::new("git").args(["-C", env!("CARGO_MANIFEST_DIR"), "log"]); }"#,
            r#"fn a() { std::env::current_exe().unwrap().parent().unwrap().join("other"); }"#,
            r#"fn a() { let mut at = current_exe().unwrap(); at.set_file_name("other"); }"#,
            r#"fn a() { Path::new(env!("CARGO_TARGET_TMPDIR")).ancestors().nth(2); }"#,
            r#"fn a() { Command::new("git").current_dir(env!("CARGO_TARGET_TMPDIR")); }"#,
            r#"fn a() { read(concat!(env!("OUT_DIR"), "/key.txt")); }"#,
            r#"fn a() { sh("cat \"$(git rev-parse --show-toplevel)/README.md\""); }"#,
            r#"fn a() { sh("cat $(git rev-parse --show-cdup)README.md") } fn b() { door.current_dir(at); }"#,
            r#"const HERE: &str = file!();"#,
            r#"#[cfg(test)] mod tests { fn a() { read("../../README.md"); } }"#,
        ] {
            assert!(way_out(&of_a_test(source)).is_some(), "{source}");
        }
    }

    #[test]
    fn what_stays_in_the_package_or_in_the_programs_own_bytes_is_not_a_way_out() {
        for source in [
            r#"const README: &str = include_str!("../../../README.md");"#,
            r#"#[path = "../../lock/tests/support/mod.rs"] mod support;"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).join("../door/tests/key.txt"); }"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).join("src"); }"#,
            r#"fn a(path: &Path) { path.parent(); }"#,
            r#"fn a() { println!("waits..."); let b = 0..2; git("main..branch"); }"#,
            r#"fn a() { Command::new("git").current_dir(folder.path()); }"#,
            r#"fn a() { Command::new("git").args(["-C", folder]); }"#,
            r#"include!(concat!(env!("OUT_DIR"), "/keys.rs"));"#,
            r#"fn a() { tempdir_in(env!("CARGO_TARGET_TMPDIR")); Command::new(current_exe()); }"#,
            r#"fn a() { Command::new("sh").args(["-c", "git rev-parse --show-toplevel"]).current_dir(at); }"#,
            r#"fn a() { git(tree, &["rev-parse", "--show-toplevel"]); }"#,
            r#"fn a() { Command::new("true").output(); }"#,
            r#"fn a() { if file != "Cargo.toml" {} }"#,
            r#"fn a() { read(env!("CARGO_BIN_EXE_door")); self.exe.with_file_name("b"); }"#,
            r#"fn a() { run(env!("CARGO_BIN_EXE_door"), dir.path().parent()); }"#,
            r#"fn a() { matches!(part, "" | "." | "..") || part == ".." || part.contains(".."); }"#,
        ] {
            assert_eq!(way_out(&of_a_test(source)), None, "{source}");
        }
    }

    #[test]
    fn a_linked_library_is_read_without_its_tests_and_may_look_from_where_it_is_started() {
        for stays in [
            r#"#[cfg(test)] mod tests { fn a() { read("../../README.md"); } }"#,
            r##"const WRITTEN: &str = r#"import os
at = os.path.join("..", "src")"#;"##,
        ] {
            assert_eq!(way_out(&of_a_linked_part(stays)), None, "{stays}");
        }
        let looks = r#"fn a() { let here = std::env::current_dir().unwrap(); here.ancestors(); }"#;
        let found = of_a_linked_part(looks);
        assert!(way_out(&found).is_none() && found.looks_around.is_some());
        for reaches in [
            r#"fn a() { read("../../README.md"); }"#,
            r#"fn a() -> &'static Path { Path::new(env!("CARGO_MANIFEST_DIR")) }"#,
            r#"const WRITTEN_IN: &str = env!("OUT_DIR");"#,
            r#"fn a() -> PathBuf { std::env::current_exe().unwrap().with_file_name("other") }"#,
        ] {
            assert!(way_out(&of_a_linked_part(reaches)).is_some(), "{reaches}");
        }
    }

    #[test]
    fn a_program_started_without_a_folder_starts_in_the_package() {
        for (source, here) in [
            (r#"fn a() { Command::new(DOOR).output(); }"#, true),
            (
                r#"fn a() { command_in_world(DOOR, state).output(); }"#,
                true,
            ),
            (
                r#"fn a() { command_in_world(DOOR, state).current_dir(state); }"#,
                false,
            ),
            (r#"fn a() { Command::new("true").output(); }"#, false),
        ] {
            assert_eq!(of_a_test(source).starts_a_program_here, here, "{source}");
        }
    }

    #[test]
    fn a_local_or_a_field_called_like_a_helper_does_not_use_it() {
        let used = |text: &str| {
            let text = format!("fn a() {{ at.parent(); {text} }}");
            of_a_test(&text).names.contains("package")
        };
        for uses in [
            "apart::package();",
            "at.map(package);",
            "use apart::package;",
        ] {
            assert!(used(uses), "{uses}");
        }
        for is_another in ["let package = 1;", "World { package: 1 }", "world.package;"] {
            assert!(!used(is_another), "{is_another}");
        }
    }

    #[test]
    fn a_helper_that_hands_out_a_folder_of_the_checkout_is_named() {
        let source = r#"
const HERE: &str = env!("CARGO_MANIFEST_DIR");
pub fn package() -> &'static Path { Path::new(HERE) }
pub fn keys() -> PathBuf { package().join("keys") }
fn running() -> PathBuf { std::env::current_exe().unwrap() }
fn elsewhere() -> PathBuf { tempdir().unwrap().keep() }
fn new() -> World { World(env!("CARGO_MANIFEST_DIR")) }
"#;
        let helpers = of_a_test(source).helpers_that_name_a_folder;
        let helpers: Vec<&str> = helpers.iter().map(String::as_str).collect();
        assert_eq!(helpers, ["HERE", "keys", "package", "running"]);
    }
}
