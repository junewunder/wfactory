use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::endless_wait_lint::is_only_for_tests;
use crate::files;
use crate::test_items::{Word, regions, words};

const LIST: &str = "xtask/linux_only.toml";
const WHY: &str = "macOS has nothing by these names, and code that uses them compiles there and then answers wrongly. Call what the named module of crates/os offers, or add it there. Text that only describes commands goes in a list of strings, which this lint does not refuse. Only a file that is itself for Linux has an entry with its reason in xtask/linux_only.toml";

const LINUX: &str = "linux";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Path,
    Variable,
    SystemdsProgram,
    Program,
    Module,
}

const NAMES: &[(&str, Kind, &str)] = &[
    ("/proc/meminfo", Kind::Path, "memory"),
    ("/proc/loadavg", Kind::Path, "cores"),
    ("/proc/locks", Kind::Path, "locks"),
    ("/proc/net", Kind::Path, "listeners"),
    ("/proc/self/exe", Kind::Path, "build"),
    ("/proc/self/cgroup", Kind::Path, "followed"),
    ("/proc", Kind::Path, "process"),
    ("/sys/fs/cgroup", Kind::Path, "held"),
    ("/sys", Kind::Path, "cores"),
    ("/dev/shm", Kind::Path, "fence"),
    ("XDG_RUNTIME_DIR", Kind::Variable, "machine_folder"),
    ("systemctl", Kind::SystemdsProgram, "systemd"),
    ("systemd-run", Kind::SystemdsProgram, "systemd"),
    ("systemd-inhibit", Kind::SystemdsProgram, "awake"),
    ("loginctl", Kind::SystemdsProgram, "systemd"),
    ("journalctl", Kind::SystemdsProgram, "systemd"),
    ("setsid", Kind::Program, "supervisor"),
    ("flock", Kind::Program, "locks"),
    ("std::os::linux", Kind::Module, "process"),
];

const TAKES_A_PROGRAM: [&str; 9] = [
    "arg",
    "args",
    "command",
    "command_in_world",
    "from",
    "join",
    "new",
    "run",
    "spawn",
];
const NO_CALL: [&str; 8] = ["as", "else", "if", "in", "let", "match", "return", "while"];
const RUNS_THE_NEXT_WORD: [&str; 6] = ["do", "else", "exec", "nohup", "sudo", "then"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    Call { takes_a_program: bool },
    List,
    Neither,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Used {
    Program,
    Entry,
    Value,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamedAt {
    pub line: usize,
    pub name: &'static str,
    pub module: &'static str,
}

fn opens(words: &[Word<'_>], at: usize, constant_functions: &BTreeSet<&str>) -> Within {
    let before = |back: usize| at.checked_sub(back).map_or("", |at| words[at].text);
    if words[at].text == "[" {
        let is_an_attribute = before(1) == "#" || (before(1) == "!" && before(2) == "#");
        return if is_an_attribute {
            Within::Neither
        } else {
            Within::List
        };
    }
    let called = before(1);
    if constant_functions.contains(called) {
        return Within::List;
    }
    let starts_as_a_function = called.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    let is_a_call = matches!(called, "!" | ">") || starts_as_a_function;
    if words[at].text != "(" || !is_a_call || NO_CALL.contains(&called) {
        return Within::Neither;
    }
    Within::Call {
        takes_a_program: TAKES_A_PROGRAM.contains(&called) && before(4) != "String",
    }
}

fn used(within: &[Within]) -> Used {
    let mut around = within
        .iter()
        .rev()
        .filter(|within| **within != Within::Neither);
    let nearest = around.next();
    let holds_the_list = around.next();
    match (nearest, holds_the_list) {
        (
            Some(Within::Call {
                takes_a_program: true,
            }),
            _,
        )
        | (
            Some(Within::List),
            Some(Within::Call {
                takes_a_program: true,
            }),
        ) => Used::Program,
        (Some(Within::List), _) => Used::Entry,
        _ => Used::Value,
    }
}

fn text_of(literal: &str) -> Option<(usize, &str)> {
    let prefix = literal.trim_start_matches(['b', 'c', 'r', '#']);
    let opening = literal.len() - prefix.len();
    let text = prefix.strip_prefix('"')?.trim_end_matches('#');
    Some((opening + 1, text.strip_suffix('"').unwrap_or(text)))
}

fn goes_on(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

fn stands_apart(before: &str, after: &str, kind: Kind) -> bool {
    let escaped = ["\\n", "\\t", "\\r"]
        .iter()
        .any(|escape| before.ends_with(escape));
    let joined = before.ends_with(|c| {
        goes_on(c) || kind != Kind::Variable && c == '.' || kind == Kind::Path && "/}~".contains(c)
    });
    (escaped || !joined) && !after.starts_with(goes_on)
}

fn is_where_a_command_starts(before: &str) -> bool {
    let before = before.trim_end_matches(' ');
    before.is_empty()
        || before.ends_with("\\n")
        || before.ends_with(['\n', ';', '&', '|', '(', '`', '\'', '{'])
        || before
            .split_whitespace()
            .next_back()
            .is_some_and(|word| RUNS_THE_NEXT_WORD.contains(&word))
}

fn has_an_argument(after: &str) -> bool {
    after
        .strip_prefix(' ')
        .is_some_and(|rest| rest.starts_with(|c: char| !c.is_whitespace()))
}

fn uses(kind: Kind, before: &str, after: &str, used: Used, is_test: bool) -> bool {
    match (kind, used) {
        (Kind::Module, _) | (_, Used::Entry) => false,
        (Kind::Path, _) => {
            !is_test || before.is_empty() || before.trim_end().ends_with(['<', '"', '\''])
        }
        (Kind::Variable, _) => {
            !is_test || before.is_empty() && after.is_empty() || before.ends_with(['$', '{'])
        }
        (_, Used::Program) if after.is_empty() => before.is_empty() || before.ends_with('/'),
        (_, Used::Value) if is_test => false,
        (Kind::SystemdsProgram, _) => has_an_argument(after),
        (Kind::Program, _) => has_an_argument(after) && is_where_a_command_starts(before),
    }
}

fn names_in(text: &str, used: Used, is_test: bool) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for (which, (name, kind, _)) in NAMES.iter().enumerate() {
        for (at, _) in text.match_indices(name) {
            let (before, after) = (&text[..at], &text[at + name.len()..]);
            if found.iter().all(|(taken, _)| *taken != at)
                && stands_apart(before, after, *kind)
                && uses(*kind, before, after, used, is_test)
            {
                found.push((at, which));
            }
        }
    }
    found
}

fn constants<'a>(words: &[Word<'a>]) -> BTreeMap<&'a str, &'a str> {
    let mut constants = BTreeMap::new();
    for (at, word) in words.iter().enumerate() {
        if !matches!(word.text, "const" | "static") {
            continue;
        }
        let ends = words[at..].iter().take(12).position(|end| end.text == ";");
        let Some(ends) = ends.filter(|ends| *ends > 3) else {
            continue;
        };
        if let [equals, value] = &words[at + ends - 2..at + ends]
            && equals.text == "="
            && let Some((_, text)) = text_of(value.text)
        {
            constants.insert(words[at + 1].text, text);
        }
    }
    constants
}

fn names_the_linux_module(words: &[Word<'_>], at: usize) -> bool {
    let is = |at: Option<usize>, text: &str| {
        at.and_then(|at| words.get(at))
            .is_some_and(|word| word.text == text)
    };
    let is_a_part = |at: usize| is(at.checked_sub(1), ":") && is(at.checked_sub(3), "os");
    let holds_parts = is(Some(at + 1), ":") && is(Some(at + 2), ":");
    words[at].text == LINUX && (is_a_part(at) || holds_parts)
}

pub fn names_only_linux_has(source: &str, whole_file_is_tests: bool) -> Vec<NamedAt> {
    let words = words(source);
    let tests = regions(source).tests;
    let constants = constants(&words);
    let constant_functions: BTreeSet<&str> = words
        .windows(3)
        .filter(|three| three[0].text == "const" && three[1].text == "fn")
        .map(|three| three[2].text)
        .collect();
    let mut within = Vec::new();
    let mut found = BTreeSet::new();
    let mut find = |offset: usize, which: usize| {
        let (name, _, module) = NAMES[which];
        found.insert(NamedAt {
            line: source[..offset].matches('\n').count() + 1,
            name,
            module,
        });
    };
    for (at, word) in words.iter().enumerate() {
        match word.text {
            "(" | "[" | "{" => within.push(opens(&words, at, &constant_functions)),
            ")" | "]" | "}" => {
                within.pop();
            }
            _ => {}
        }
        let is_test = whole_file_is_tests || tests.iter().any(|region| word.starts_in(region));
        if names_the_linux_module(&words, at) {
            find(word.start(), NAMES.len() - 1);
        } else if let Some((opening, text)) = text_of(word.text) {
            for (inside, which) in names_in(text, used(&within), is_test) {
                find(word.start() + opening + inside, which);
            }
        } else if let Some(text) = constants.get(word.text)
            && used(&within) == Used::Program
        {
            for (_, which) in names_in(text, Used::Program, is_test) {
                if matches!(NAMES[which].1, Kind::Program | Kind::SystemdsProgram) {
                    find(word.start(), which);
                }
            }
        }
    }
    found.into_iter().collect()
}

fn is_a_module_of_tests(relative: &Path) -> bool {
    is_only_for_tests(relative)
        || relative
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| stem.ends_with("_tests"))
}

pub fn scan(root: &Path, sources: &[PathBuf]) -> anyhow::Result<BTreeMap<PathBuf, Vec<NamedAt>>> {
    let mut found = BTreeMap::new();
    for path in sources {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let source = std::fs::read_to_string(path)?;
        if !NAMES.iter().any(|(name, ..)| source.contains(name)) && !source.contains(LINUX) {
            continue;
        }
        let named = names_only_linux_has(&source, is_a_module_of_tests(relative));
        if !named.is_empty() {
            found.insert(relative.to_path_buf(), named);
        }
    }
    Ok(found)
}

fn listed(root: &Path) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let text = std::fs::read_to_string(root.join(LIST)).with_context(|| {
        format!("cannot read {LIST}, the list of files that may use names only Linux has")
    })?;
    toml::from_str(&text)
        .with_context(|| format!("{LIST} holds lines of the form \"path\" = \"reason\""))
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let listed = listed(root)?;
    let found = scan(root, &files::with_extension(root, "rs")?)?;
    let mut wrong = Vec::new();
    for (path, named) in found.iter().filter(|(path, _)| !listed.contains_key(*path)) {
        wrong.extend(named.iter().map(|NamedAt { line, name, module }| {
            format!(
                "{}:{line}: only Linux has {name}, and its place is crates/os/src/{module}.rs",
                path.display()
            )
        }));
    }
    if !wrong.is_empty() {
        wrong.push(String::from(WHY));
    }
    for (path, reason) in &listed {
        if !found.contains_key(path) {
            wrong.push(format!(
                "{LIST}: delete the entry for {}: that file uses no name that only Linux has",
                path.display()
            ));
        } else if reason.trim().is_empty() {
            wrong.push(format!(
                "{LIST}: say why {} may use names only Linux has",
                path.display()
            ));
        }
    }
    if wrong.is_empty() {
        return Ok(());
    }
    bail!(wrong.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{LIST, NAMES, NamedAt, check, names_only_linux_has};
    use crate::files::tests::Checkout;

    const READS_ITS_STATUS: &str = include_str!("reads_its_status.txt");
    const USES: &str = include_str!("linux_only_uses.txt");
    const DESCRIBES: &str = include_str!("linux_only_described.txt");

    fn told(checkout: &Checkout) -> String {
        check(checkout.root()).unwrap_err().to_string()
    }

    fn lines(source: &str, is_test: bool) -> Vec<(usize, &'static str)> {
        names_only_linux_has(source, is_test)
            .into_iter()
            .map(|NamedAt { line, name, .. }| (line, name))
            .collect()
    }

    fn marked(source: &str, mark: &str) -> Vec<(usize, &'static str)> {
        source
            .lines()
            .enumerate()
            .filter_map(|(at, line)| {
                let (_, asked) = line.split_once(mark)?;
                let known = NAMES.iter().find(|(name, ..)| *name == asked.trim());
                Some((at + 1, known.unwrap().0))
            })
            .collect()
    }

    #[test]
    fn a_file_that_reads_its_status_in_proc_is_refused_with_its_line_and_the_module_to_use() {
        let checkout = Checkout::on_main(&[(LIST, ""), ("crates/a/src/lib.rs", READS_ITS_STATUS)]);
        let told = told(&checkout);
        assert!(
            told.starts_with(
                "crates/a/src/lib.rs:2: only Linux has /proc, and its place is crates/os/src/process.rs\n"
            ),
            "{told}"
        );
        checkout.put(
            LIST,
            "\"crates/a/src/lib.rs\" = \"it stands for the made-up runner\"\n",
        );
        check(checkout.root()).unwrap();
    }

    #[test]
    fn every_use_marked_in_the_sample_is_found_and_nothing_else() {
        let expected = marked(USES, "// uses ");
        assert_eq!(lines(USES, false), expected);
        let names: std::collections::BTreeSet<_> =
            expected.into_iter().map(|(_, name)| name).collect();
        let is_part_of_another = |name: &str| {
            NAMES
                .iter()
                .any(|(other, ..)| *other != name && name.starts_with(other))
        };
        for (name, ..) in NAMES.iter().filter(|(name, ..)| !is_part_of_another(name)) {
            assert!(names.contains(name), "the sample shows no use of {name}");
        }
    }

    #[test]
    fn text_that_only_describes_commands_is_not_found() {
        assert_eq!(lines(DESCRIBES, false), []);
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let table = root.join("crates/wf/src/report/shell/public.rs");
        let table = std::fs::read_to_string(table).unwrap();
        assert!(table.contains("\"systemctl\""));
        assert_eq!(lines(&table, false), []);
    }

    #[test]
    fn a_test_may_repeat_a_message_and_may_not_start_the_program() {
        let repeats = "fn a() { assert!(said.contains(\"loginctl enable-linger\")); }";
        let starts = "fn a() { Command::new(\"loginctl\").arg(\"enable-linger\"); }";
        assert_eq!(lines(repeats, true), []);
        assert_eq!(lines(repeats, false), [(1, "loginctl")]);
        assert_eq!(lines(starts, true), [(1, "loginctl")]);
        let in_a_module = format!("#[cfg(test)]\nmod tests {{ {repeats} }}\n");
        assert_eq!(lines(&in_a_module, false), []);
    }

    #[test]
    fn an_entry_for_a_file_with_no_such_name_or_no_such_file_is_to_be_deleted() {
        let checkout = Checkout::on_main(&[
            (
                LIST,
                "\"crates/a/src/lib.rs\" = \"it is for Linux\"\n\"crates/a/src/gone.rs\" = \"so was it\"\n",
            ),
            ("crates/a/src/lib.rs", DESCRIBES),
        ]);
        let told = told(&checkout);
        assert_eq!(told.lines().count(), 2, "{told}");
        for path in ["crates/a/src/lib.rs", "crates/a/src/gone.rs"] {
            assert!(
                told.contains(&format!("{LIST}: delete the entry for {path}:")),
                "{told}"
            );
        }
    }

    #[test]
    fn an_entry_without_a_reason_is_refused() {
        let checkout = Checkout::on_main(&[
            (LIST, "\"crates/a/src/lib.rs\" = \" \"\n"),
            ("crates/a/src/lib.rs", READS_ITS_STATUS),
        ]);
        let told = told(&checkout);
        assert!(
            told.starts_with(&format!("{LIST}: say why crates/a/src/lib.rs")),
            "{told}"
        );
    }

    #[test]
    fn every_module_the_error_names_exists() {
        let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/os/src");
        for (name, _, module) in NAMES {
            assert!(
                modules.join(format!("{module}.rs")).is_file(),
                "crates/os has no {module}, which the lint names as the place for {name}"
            );
        }
    }
}
