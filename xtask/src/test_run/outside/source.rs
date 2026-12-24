use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::scripts::{Scripts, lists_files};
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
const OPENS: [&str; 3] = ["(", "[", "{"];
const CLOSES: [&str; 3] = [")", "]", "}"];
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
const CARGO_LOOKS_UP_FROM: &str = "Cargo.toml";
const IS_A_FILE: [&str; 8] = ["html", "json", "md", "py", "rs", "sh", "toml", "txt"];
const COMES_BEFORE_A_FOLDER: [&str; 13] = [
    "&", "(", ")", ",", ".", ":", "[", "Path", "PathBuf", "arg", "args", "from", "new",
];
const LOOKS_IN_A_GIVEN_FOLDER: [&str; 3] = ["join", "set_file_name", "with_file_name"];
const GIVES_AN_ENDING: [&str; 2] = ["set_extension", "with_extension"];
const READS_NO_FILE: [&str; 4] = ["\"false\"", "\"kill\"", "\"sleep\"", "\"true\""];
const MAY_LIST_FILES: [&str; 6] = [
    "\"bash\"",
    "\"find\"",
    "\"ls\"",
    "\"python\"",
    "\"python3\"",
    "\"sh\"",
];
const TELLS_A_PERSON: [&str; 7] = [
    "about",
    "after_help",
    "after_long_help",
    "before_help",
    "help",
    "long_about",
    "long_help",
];
const ONLY_ADDS_TO_WHAT_IT_HAS: [&str; 2] = ["arg", "join"];
const ENDS_A_PATH: [char; 13] = [
    '"', '\'', '`', '=', ';', ':', ',', '|', '<', '>', '&', '\\', '#',
];
const UNKNOWN_UNTIL_IT_RUNS: [char; 7] = ['$', '{', '}', '(', ')', '*', '~'];

pub fn finds_the_checkout(text: &str) -> Option<&'static str> {
    FINDS_THE_CHECKOUT
        .into_iter()
        .find(|finds| text.contains(finds))
}

#[derive(Default)]
pub struct Known {
    pub libraries: BTreeSet<String>,
    pub scripts: Scripts,
}

pub struct Place(Vec<String>);

impl Place {
    pub fn of(root: &Path, package: &Path) -> Place {
        let within = package.strip_prefix(root).unwrap_or(package);
        let parts = within
            .iter()
            .map(|part| part.to_string_lossy().into_owned());
        Place(parts.collect())
    }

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
    pub names_its_own_package_at: Option<usize>,
    reaches: Vec<Found>,
    pub names_what_a_build_script_wrote_at: Option<usize>,
    pub looks_around: Option<Found>,
    pub starts_a_program_here: bool,
    pub goes_up_at: Option<usize>,
    pub helpers_that_name_a_folder: BTreeSet<String>,
    pub helpers_to_start_in: BTreeSet<String>,
    pub starts_programs_in: Vec<Given>,
    pub names_a_folder_to_start_in: Option<Found>,
    pub takes_the_current_folder: Option<Found>,
    pub asks_where_it_is: Option<Found>,
    pub uses: BTreeSet<String>,
    pub libraries: BTreeSet<String>,
    pub modules: Vec<Module>,
    pub names_the_current_folder: Option<Found>,
    pub starts_anything_here: Option<Found>,
    pub lists_the_current_folder: Option<Found>,
    pub relative_paths: Vec<RelativePath>,
    pub scripts: Vec<NamedScript>,
    pub constants: BTreeSet<String>,
    pub constants_handed_on: BTreeSet<String>,
}

#[derive(Debug)]
pub struct RelativePath {
    pub line: usize,
    pub path: String,
    pub is_made_a_path: bool,
}

#[derive(Debug)]
pub struct NamedScript {
    pub package: PathBuf,
    pub line: usize,
    pub way_out: String,
    pub is_looked_for_in_a_given_folder: bool,
    pub constant: Option<String>,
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

impl RelativePath {
    pub fn is_a_path_of(&self, package: &Path) -> bool {
        let at = package.join(&self.path);
        let is_more_than_a_word = self.path.contains('/');
        self.is_made_a_path || at.is_file() || (is_more_than_a_word && at.exists())
    }
}

impl Source {
    pub fn of_a_test(text: &str, known: &Known) -> Source {
        Source::read(text, false, known)
    }

    pub fn of_a_linked_part(text: &str, known: &Known) -> Source {
        Source::read(text, true, known)
    }

    fn read(text: &str, linked: bool, known: &Known) -> Source {
        let code = Code {
            text,
            words: compiled(text, linked),
        };
        let all = 0..code.words.len();
        let goes_up = code.first(all.clone(), |at| code.goes_up(at));
        let named = |is: &dyn Fn(usize) -> bool| -> BTreeSet<String> {
            let named = all.clone().filter(|at| is(*at));
            named.map(|at| code.words[at].text.to_owned()).collect()
        };
        let first = |is: &dyn Fn(usize) -> bool| {
            let at = code.first(all.clone(), is)?;
            let name = code.words[at].text.trim_matches('"');
            Some(code.found(at, format!("names {name}")))
        };
        let mut found = Source {
            linked,
            goes_up_at: goes_up.map(|at| code.words[at].line_in(text)),
            uses: named(&|at| code.uses_an_item(at)),
            libraries: named(&|at| known.libraries.contains(code.words[at].text)),
            names_a_folder_to_start_in: first(&|at| code.names_a_folder_to_start_in(at)),
            asks_where_it_is: first(&|at| code.asks_where_it_is(at)),
            takes_the_current_folder: first(&|at| code.takes_the_current_folder(at)),
            relative_paths: code.relative_paths(),
            modules: code.modules(),
            ..Source::default()
        };
        code.paths_named(&mut found);
        code.ways_up(&mut found);
        code.programs_started(&mut found);
        if !known.scripts.is_empty() {
            let with_what_the_compiler_reads = Code {
                text,
                words: without_tests_if(linked, text),
            };
            with_what_the_compiler_reads.scripts_named(&known.scripts, &mut found);
        }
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
    let mut kept: Vec<Word<'_>> = Vec::new();
    let mut inside = 0usize;
    for word in words(text) {
        if left_out.iter().any(|region| word.starts_in(region)) {
            continue;
        }
        let opens = OPENS.contains(&word.text);
        if inside > 0 {
            inside += usize::from(opens);
            inside -= usize::from(CLOSES.contains(&word.text));
        } else if opens && ends_with_a_macro_the_compiler_reads(&kept) {
            kept.truncate(kept.len() - 2);
            inside = 1;
        } else {
            kept.push(word);
        }
    }
    kept
}

fn without_tests_if(linked: bool, text: &str) -> Vec<Word<'_>> {
    let mut left_out = regions(text).tests;
    left_out.retain(|_| linked);
    words(text)
        .into_iter()
        .filter(|word| !left_out.iter().any(|region| word.starts_in(region)))
        .collect()
}

fn is_a_constant(name: &str) -> bool {
    let mut letters = name.chars();
    letters.next().is_some_and(char::is_uppercase)
        && letters.all(|c| c.is_uppercase() || c.is_numeric() || c == '_')
}

fn constants_written_into(literal: &str) -> impl Iterator<Item = &str> {
    literal
        .split('{')
        .skip(1)
        .filter_map(|after| after.split(['}', ':']).next())
        .filter(|name| is_a_constant(name))
}

fn ends_with_a_macro_the_compiler_reads(words: &[Word<'_>]) -> bool {
    matches!(words, [.., name, mark] if mark.text == "!" && READ_BY_THE_COMPILER.contains(&name.text))
}

fn is_a_text_to_write(literal: &str) -> bool {
    literal.contains(char::is_whitespace) || literal.contains("\\n")
}

fn is_named_like_a_file(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| IS_A_FILE.contains(&extension))
}

fn written_in(literal: &str) -> &str {
    let after = literal.split_once('"').map_or(literal, |(_, after)| after);
    after.rsplit_once('"').map_or(after, |(within, _)| within)
}

fn is_a_way_to_the_current_folder(path: &str) -> bool {
    let is_relative = !path.is_empty() && !path.starts_with('/');
    let mut parts = path.split('/');
    is_relative
        && !is_a_text_to_write(path)
        && !is_named_like_a_file(path)
        && (parts.clone().any(|part| part == "..")
            || parts.all(|part| part.is_empty() || part == "."))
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
            || self.names_what_a_build_script_wrote(at)
    }

    fn names_a_folder_to_start_in(&self, at: usize) -> bool {
        let names_a_folder = self.names_the_package(at)
            || self.is(at, NAMES_THE_BUILD_FOLDER)
            || self.names_what_a_build_script_wrote(at);
        names_a_folder && !self.goes_down_to_a_file(at)
    }

    fn goes_down_to_a_file(&self, named: usize) -> bool {
        let is_joined_when_compiled = named >= 6 && self.is(named - 6, "concat");
        let mut at = named + 1;
        let mut last = "";
        loop {
            while self.is(at, ")") {
                at += 1;
            }
            if self.is(at, ",") && is_joined_when_compiled {
                at += 1;
            } else if self.is(at, ".") && self.is_called(at + 1, "join") {
                at += 3;
            } else {
                break;
            }
            if !self.is_literal(at) {
                return false;
            }
            last = self.words[at].text.trim_matches('"');
            at += 1;
        }
        last.rsplit('/').next() != Some(CARGO_LOOKS_UP_FROM) && is_named_like_a_file(last)
    }

    fn asks_where_it_is(&self, at: usize) -> bool {
        self.is_called(at, "current_dir") && self.is(at + 2, ")")
    }

    fn takes_the_current_folder(&self, at: usize) -> bool {
        let is_handed_on = (self.is(at, "\".\"") || self.is(at, "\"./\""))
            && at >= 2
            && self.is(at - 1, "(")
            && !self.is_given_to(at, &ONLY_LOOKS_AT_TEXT)
            && !self.is_given_to(at, &ONLY_ADDS_TO_WHAT_IT_HAS)
            && !self.is_given_to(at, &["push"]);
        is_handed_on || self.asks_where_it_is(at)
    }

    fn is_given_to(&self, at: usize, names: &[&str]) -> bool {
        at >= 2 && self.is(at - 1, "(") && names.contains(&self.words[at - 2].text)
    }

    fn is_read_as_text(&self, at: usize) -> bool {
        let opens = self.opened_around(at);
        opens.is_some_and(|opens| {
            opens >= 2
                && self.is(opens, "(")
                && self.is(opens - 2, ".")
                && ONLY_LOOKS_AT_TEXT.contains(&self.words[opens - 1].text)
        })
    }

    fn opened_around(&self, at: usize) -> Option<usize> {
        let mut depth = 0usize;
        (0..at).rev().find(|before| {
            let word = self.words[*before].text;
            let is_around = depth == 0 && OPENS.contains(&word);
            depth += usize::from(CLOSES.contains(&word));
            depth = depth.saturating_sub(usize::from(OPENS.contains(&word)));
            is_around
        })
    }

    fn is_only_compared(&self, at: usize) -> bool {
        let before = |back: usize, text: &str| at >= back && self.is(at - back, text);
        let is_compared = before(1, "=") && (before(2, "=") || before(2, "!"));
        let is_an_arm = self.is(at + 1, "=") && self.is(at + 2, ">");
        let is_another_pattern = before(1, "|") && at >= 2 && self.is_literal(at - 2);
        is_compared || is_an_arm || is_another_pattern || self.is(at + 1, "|")
    }

    fn is_made_a_path(&self, at: usize) -> bool {
        let is_made_by = |name: &str, of: &str| {
            at >= 5 && self.is(at - 1, "(") && self.is(at - 2, name) && self.is(at - 5, of)
        };
        is_made_by("new", "Path") || is_made_by("from", "PathBuf")
    }

    fn is_an_empty_path(&self, at: usize) -> bool {
        let is_written =
            self.is(at, "\"\"") && (self.is_made_a_path(at) || self.is_given_to(at, &["read_dir"]));
        let is_made = at >= 3
            && self.is(at - 3, "PathBuf")
            && (self.is_called(at, "new") || self.is_called(at, "default"));
        is_written || is_made
    }

    fn relative_paths(&self) -> Vec<RelativePath> {
        let all = 0..self.words.len();
        all.filter(|at| self.is_literal(*at))
            .filter_map(|at| {
                let path = written_in(self.words[at].text);
                let is_relative = !path.is_empty() && !path.starts_with('/');
                let is_made_a_path = self.is_made_a_path(at);
                let may_be_handed_on = is_relative
                    && !is_a_text_to_write(path)
                    && !self.is_only_compared(at)
                    && !self.is_read_as_text(at)
                    && !self.is_given_to(at, &LOOKS_IN_A_GIVEN_FOLDER)
                    && !(is_made_a_path && self.is_given_to(at - 5, &LOOKS_IN_A_GIVEN_FOLDER));
                may_be_handed_on.then(|| RelativePath {
                    line: self.words[at].line_in(self.text),
                    path: path.to_owned(),
                    is_made_a_path,
                })
            })
            .collect()
    }

    fn names_the_current_folder(&self, at: usize) -> bool {
        let is_handed_on = self.is_literal(at)
            && is_a_way_to_the_current_folder(written_in(self.words[at].text))
            && !self.is_only_compared(at)
            && !self.is_read_as_text(at)
            && !self.is_given_to(at, &ONLY_ADDS_TO_WHAT_IT_HAS);
        is_handed_on || self.asks_where_it_is(at) || self.is_an_empty_path(at)
    }

    fn stays_where_it_is(&self, after: usize) -> bool {
        self.words[after..]
            .iter()
            .find(|word| !COMES_BEFORE_A_FOLDER.contains(&word.text))
            .is_some_and(|word| word.text.starts_with('"') && !word.text.starts_with("\"/"))
    }

    fn names_what_a_build_script_wrote(&self, at: usize) -> bool {
        self.is(at, WRITTEN_BY_A_BUILD_SCRIPT)
            && at >= 3
            && self.is(at - 2, "!")
            && READ_WHEN_COMPILED.contains(&self.words[at - 3].text)
    }

    fn says_where(&self, at: usize) -> Option<Range<usize>> {
        if self.is_called(at, "current_dir") && !self.asks_where_it_is(at) {
            return (!self.stays_where_it_is(at + 1)).then(|| at + 2..self.closes(at + 1));
        }
        let is_said_next = !self.words[at].text.contains('=');
        let says_where = self.begins_with_one_of(at, &SAYS_WHERE)
            && !(is_said_next && self.stays_where_it_is(at + 1));
        says_where.then(|| at..self.next_outside_brackets(at, &[";", "}"]))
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
        let comes_after_a_bar = at > 0 && self.is(at - 1, "|");
        comes_after_a_bar || self.is_only_compared(at) || self.is_given_to(at, &ONLY_LOOKS_AT_TEXT)
    }

    fn paths_named(&self, found: &mut Source) {
        for at in 0..self.words.len() {
            let is_file_macro = self.is(at, "file") && self.is(at + 1, "!") && self.is(at + 2, "(");
            if self.is(at, NAMES_THE_CHECKOUT) || is_file_macro {
                found
                    .reaches
                    .push(self.found(at, "names a path from the checkout's root"));
            } else if self.names_what_a_build_script_wrote(at) {
                let line = self.words[at].line_in(self.text);
                found.names_what_a_build_script_wrote_at.get_or_insert(line);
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
        found.helpers_that_name_a_folder =
            self.helpers_that_name(|at| self.names_a_folder_of_the_checkout(at));
        found.helpers_to_start_in = self.helpers_that_name(|at| {
            self.names_a_folder_to_start_in(at) || self.takes_the_current_folder(at)
        });

        let all = 0..self.words.len();
        let up = self.first(all.clone(), |at| self.goes_up(at));
        let Some(up) = up else { return };
        let names_a_folder = |at| self.names_a_folder_of_the_checkout(at);
        if let Some(named) = self.first(all.clone(), names_a_folder) {
            let named = self.words[named].text.trim_matches('"');
            let how = format!("goes up from a folder, in a file that names {named}");
            found.reaches.push(self.found(up, how));
        }
        let asks_where_it_is = self.first(all, |at| self.asks_where_it_is(at));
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

    fn helpers_that_name(&self, names_it: impl Fn(usize) -> bool) -> BTreeSet<String> {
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
            .map(|function| {
                let parameters = self.parameters_of(&function);
                (function.name, function.body, parameters)
            });
        let of_constants = self.constants_defined().into_iter();
        let of_constants = of_constants.map(|(name, given)| (name, given, BTreeSet::new()));
        let mut others: Vec<(&str, Range<usize>, BTreeSet<&str>)> =
            of_functions.chain(of_constants).collect();
        let mut helpers = BTreeSet::new();
        loop {
            let (more, rest): (Vec<_>, Vec<_>) =
                others.into_iter().partition(|(_, given, parameters)| {
                    self.first(given.clone(), |at| {
                        let is_a_helper = helpers.contains(self.words[at].text)
                            && !self.is_one_of(parameters, at);
                        names_it(at) || is_a_helper
                    })
                    .is_some()
                });
            if more.is_empty() {
                return helpers;
            }
            helpers.extend(more.into_iter().map(|(name, ..)| name.to_owned()));
            others = rest;
        }
    }

    fn parameters_of(&self, function: &Function<'a>) -> BTreeSet<&'a str> {
        let signature = function.signature.clone();
        let is_a_parameter = |at: &usize| {
            self.is(at + 1, ":")
                && !self.is(at + 2, ":")
                && (self.is(at - 1, "(") || self.is(at - 1, ",") || self.is(at - 1, "mut"))
        };
        signature
            .skip(2)
            .filter(is_a_parameter)
            .map(|at| self.words[at].text)
            .collect()
    }

    fn is_one_of(&self, parameters: &BTreeSet<&str>, at: usize) -> bool {
        let is_a_method = self.is(at - 1, ".");
        let is_in_a_module = self.is(at - 1, ":") && self.is(at - 2, ":");
        parameters.contains(self.words[at].text) && !is_a_method && !is_in_a_module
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
            let mut all_started = Vec::new();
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
                    all_started.push(at);
                } else if self.is_called(at, "new") && at >= 3 && self.is(at - 3, "Command") {
                    let program = at + 2..self.closes(at + 1);
                    let looks = self.first(program, |at| {
                        LOOKS_FOR_A_CHECKOUT.iter().any(|name| self.is(at, name))
                    });
                    if looks.is_some() {
                        looking.push(at);
                    }
                    if !READS_NO_FILE.iter().any(|name| self.is(at + 2, name)) {
                        all_started.push(at);
                    }
                    started += usize::from(looks.is_some() || !self.is_literal(at + 2));
                }
            }
            found.starts_a_program_here |= started > told_where;
            if let Some(at) = all_started.get(told_where) {
                let starts = self.found(*at, "starts a program and does not say where");
                let may_list = MAY_LIST_FILES.iter().any(|name| self.is(at + 2, name));
                let lists = self.first(function.body.clone(), |at| {
                    self.is_literal(at) && lists_files(self.words[at].text)
                });
                if may_list && lists.is_some() {
                    found.lists_the_current_folder.get_or_insert(starts.clone());
                }
                found.starts_anything_here.get_or_insert(starts);
            }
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

    fn scripts_named(&self, scripts: &Scripts, found: &mut Source) {
        let all = 0..self.words.len();
        let read_here = self.first(all.clone(), |at| {
            self.is_called(at, "read_dir")
                && self
                    .first(at + 2..self.closes(at + 1), |at| {
                        self.names_the_current_folder(at)
                    })
                    .is_some()
        });
        if let Some(at) = read_here {
            let lists = self.found(at, "lists the current folder");
            found.lists_the_current_folder.get_or_insert(lists);
        }
        let names_the_current_folder =
            self.first(all.clone(), |at| self.names_the_current_folder(at));
        found.names_the_current_folder =
            names_the_current_folder.map(|at| self.found(at, "names the folder it runs in"));
        let starts_elsewhere = names_the_current_folder.is_none();
        let constants = self.constants_defined();
        let imported = self.imported();
        for at in all {
            let text = self.words[at].text;
            let is_given_a_folder = starts_elsewhere && self.is_added_to_a_given_folder(at);
            if is_a_constant(text) {
                found.constants.insert(text.to_owned());
                let is_defined = at > 0 && (self.is(at - 1, "const") || self.is(at - 1, "static"));
                let is_imported =
                    imported.iter().any(|used| used.contains(&at)) && !self.is(at + 1, "as");
                if !is_defined && !is_imported && !is_given_a_folder {
                    found.constants_handed_on.insert(text.to_owned());
                }
            }
            if !self.is_literal(at) || self.tells_a_person(at) {
                continue;
            }
            for constant in constants_written_into(text) {
                found.constants.insert(constant.to_owned());
                found.constants_handed_on.insert(constant.to_owned());
            }
            let is_an_ending = at >= 2
                && self.is(at - 1, "(")
                && GIVES_AN_ENDING.contains(&self.words[at - 2].text);
            let mut named = text.to_owned();
            for escape in ["\\n", "\\r", "\\t"] {
                named = named.replace(escape, " ");
            }
            if is_an_ending {
                named = format!(".{}", named.trim_matches('"'));
            }
            let constant = constants
                .iter()
                .find(|(_, given)| {
                    given.contains(&at) && given.end == at + 1 && self.is(at - 1, "=")
                })
                .filter(|_| starts_elsewhere)
                .map(|(name, _)| (*name).to_owned());
            for (package, way_out) in scripts.named_in(&named) {
                found.scripts.push(NamedScript {
                    package: package.to_path_buf(),
                    line: self.words[at].line_in(self.text),
                    way_out: way_out.clone(),
                    is_looked_for_in_a_given_folder: is_given_a_folder || constant.is_some(),
                    constant: constant.clone(),
                });
            }
        }
    }

    fn constants_defined(&self) -> Vec<(&'a str, Range<usize>)> {
        (0..self.words.len())
            .filter(|at| (self.is(*at, "const") || self.is(*at, "static")) && self.is(at + 2, ":"))
            .map(|at| {
                let ends = self.next_outside_brackets(at, &[";"]);
                (self.words[at + 1].text, at + 2..ends)
            })
            .collect()
    }

    fn imported(&self) -> Vec<Range<usize>> {
        (0..self.words.len())
            .filter(|at| self.is(*at, "use"))
            .map(|at| at..self.next_outside_brackets(at, &[";"]))
            .collect()
    }

    fn is_added_to_a_given_folder(&self, at: usize) -> bool {
        let is_added = at >= 3
            && self.is(at - 1, "(")
            && self.is(at + 1, ")")
            && self.is(at - 3, ".")
            && LOOKS_IN_A_GIVEN_FOLDER.contains(&self.words[at - 2].text);
        is_added
            && self
                .first(self.goes_up_from(at - 2), |at| {
                    self.is_literal(at) || is_a_constant(self.words[at].text)
                })
                .is_none()
    }

    fn tells_a_person(&self, at: usize) -> bool {
        at >= 3
            && self.is(at - 1, "=")
            && TELLS_A_PERSON.contains(&self.words[at - 2].text)
            && (self.is(at - 3, "(") || self.is(at - 3, ","))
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
        Source::of_a_test(text, &Known::default())
    }

    fn of_a_linked_part(text: &str) -> Source {
        Source::of_a_linked_part(text, &Known::default())
    }

    fn way_out(source: &Source) -> Option<String> {
        let place = Place::of(Path::new("/w"), Path::new("/w/crates/door"));
        Some(source.way_out_of(&place, !source.linked)?.how)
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
            r#"fn a() -> &'static Path { Path::new(env!("OUT_DIR")).parent().unwrap() }"#,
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
            of_a_test(&text).uses.contains("package")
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
fn log(package: &Path) -> PathBuf { package.join("log") }
fn listed(mut keys: Vec<PathBuf>, here: &Path) -> PathBuf { sorted(keys).join(here) }
fn beside(package: &Path) -> PathBuf { apart::package().join(package) }
fn root() -> PathBuf { var_os("ROOT").map_or_else(package, PathBuf::from) }
fn either(at: Option<PathBuf>) -> PathBuf { let other = package; at.unwrap_or_else(other) }
"#;
        let helpers = of_a_test(source).helpers_that_name_a_folder;
        let helpers: Vec<&str> = helpers.iter().map(String::as_str).collect();
        assert_eq!(
            helpers,
            [
                "HERE", "beside", "either", "keys", "package", "root", "running"
            ]
        );
    }
}
