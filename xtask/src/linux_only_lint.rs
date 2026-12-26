use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::endless_wait_lint::is_only_for_tests;
use crate::files;
use crate::test_items::{Word, regions, words};

use handed::{Source, Used};

mod handed;

const LIST: &str = "xtask/linux_only.toml";
const WHY: &str = "macOS has nothing by these names, and code that uses them compiles there and then answers wrongly. Call what the named module of crates/os offers, or add it there. The name of a program that code only describes goes in a list of strings that nothing starts, which this lint does not refuse. A path or a variable is refused in a list too. Only a file that is itself for Linux, or that must name such a path to describe it, has an entry with its reason in xtask/linux_only.toml";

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

const RUNS_THE_NEXT_WORD: [&str; 6] = ["do", "else", "exec", "nohup", "sudo", "then"];

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NamedAt {
    pub line: usize,
    pub name: &'static str,
    pub module: &'static str,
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
    let only_repeats = is_test && used != Used::Started;
    match (kind, used) {
        (Kind::Module, _) => false,
        (Kind::Path, _) => {
            let is_only_a_path = before.is_empty() && !after.contains(char::is_whitespace);
            !only_repeats || is_only_a_path || before.trim_end().ends_with(['<', '"', '\''])
        }
        (Kind::Variable, Used::Entry) => !is_test,
        (Kind::Variable, _) => {
            !only_repeats || before.is_empty() && after.is_empty() || before.ends_with(['$', '{'])
        }
        (_, Used::Entry) => false,
        (_, Used::Started | Used::NamesAFile) if after.is_empty() => {
            before.is_empty() || before.ends_with('/')
        }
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
    let handed = OnceCell::new();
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
        let is_test = whole_file_is_tests || tests.iter().any(|region| word.starts_in(region));
        if names_the_linux_module(&words, at) {
            find(word.start(), NAMES.len() - 1);
        } else if let Some((opening, text)) = text_of(word.text)
            && NAMES.iter().any(|(name, ..)| text.contains(name))
        {
            let used = handed.get_or_init(|| Source::new(&words)).used(at);
            for (inside, which) in names_in(text, used, is_test) {
                find(word.start() + opening + inside, which);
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
    fn a_test_may_not_read_such_a_path_through_a_shell_a_list_or_a_helper() {
        for (reads, name) in [
            (
                "Command::new(\"sh\").args([\"-c\", \"cat /proc/self/status\"]);",
                "/proc",
            ),
            (
                "Command::new(\"sh\").args([\"-c\", \"ls -A /dev/shm\"]);",
                "/dev/shm",
            ),
            (
                "Command::new(\"sh\").args([\"-c\", \"readlink /proc/$$/exe\"]);",
                "/proc",
            ),
            (
                "let script = \"test -e /sys/fs/cgroup\"; sh.arg(script);",
                "/sys/fs/cgroup",
            ),
            (
                "Command::new(\"sh\").args([\"-c\", \"env | grep XDG_RUNTIME_DIR\"]);",
                "XDG_RUNTIME_DIR",
            ),
            (
                "for path in [\"/proc/self/status\"] { std::fs::read(path); }",
                "/proc",
            ),
            (
                "let said = |script: &str| Command::new(\"sh\").args([\"-c\", script]); said(\"cat /proc/stat\");",
                "/proc",
            ),
        ] {
            assert_eq!(
                lines(&format!("fn a() {{ {reads} }}"), true),
                [(1, name)],
                "{reads}"
            );
        }
        for repeats in [
            "assert!(said.contains(\"cannot read /proc/loadavg\"));",
            "for command in [\"cat /proc/loadavg\", \"/proc/self/exe a\"] { assert!(reads(command)); }",
            "for part in [\"XDG_RUNTIME_DIR\"] { assert!(said.contains(part)); }",
        ] {
            assert_eq!(
                lines(&format!("fn a() {{ {repeats} }}"), true),
                [],
                "{repeats}"
            );
        }
    }

    #[test]
    fn a_program_handed_to_a_helper_that_starts_it_is_found_and_one_handed_to_another_is_not() {
        let helpers = "
            fn sh(script: &str) { let line = format!(\"cd a; {script}\"); Command::new(\"sh\").args([\"-c\", &line]); }
            fn started<A: Fn(&str) -> u8>(dir: &Path, program: &str) { command_in_world(program, dir); }
            fn again(program: &str, kept: Map<u8, u8>, dir: &Path) { started(dir, program); }
            impl World { fn ran(&self, program: &str) { Command::new(program); } }
            fn told(said: &str, program: &str) { Command::new(program); assert!(said.is_empty()); }
        ";
        for (call, name) in [
            ("sh(\"setsid sleep 30 & echo said\")", "setsid"),
            ("sh(\"echo said; setsid yes &\")", "setsid"),
            ("started(dir, \"systemctl\")", "systemctl"),
            ("again(\"systemctl\", kept, dir)", "systemctl"),
            ("world.ran(\"flock\")", "flock"),
            (
                "for program in [\"git\", \"flock\"] { started(dir, program) }",
                "flock",
            ),
        ] {
            for is_test in [true, false] {
                let source = format!("{helpers}fn a() {{ {call}; }}");
                let last = source.lines().count();
                assert_eq!(lines(&source, is_test), [(last, name)], "{call}");
            }
        }
        for call in ["told(\"flock\", \"git\")", "kept(\"setsid sleep 30\")"] {
            assert_eq!(
                lines(&format!("{helpers}fn a() {{ {call}; }}"), true),
                [],
                "{call}"
            );
        }
    }

    #[test]
    fn a_name_counts_as_started_only_where_it_is_the_one_that_is_started() {
        let other =
            "fn a() { let program = \"flock\"; { let program = \"git\"; Command::new(program); } }";
        assert_eq!(lines(other, false), []);
        let same =
            "fn a() { { let program = \"git\"; } let program = \"flock\"; Command::new(program); }";
        assert_eq!(lines(same, false), [(1, "flock")]);
    }

    #[test]
    fn a_constant_function_hides_no_other_function_of_its_name() {
        for name in ["new", "from", "run", "read"] {
            let source = format!(
                "struct A; impl A {{ const fn {name}() -> A {{ A }} }}
                fn a() {{ Command::new(\"systemctl\"); }}
                fn b() {{ Path::new(\"/proc/self/status\"); }}
                fn c() {{ PathBuf::from(\"/usr/bin/flock\"); }}
                fn d() {{ world.run(\"setsid\"); }}"
            );
            assert_eq!(
                lines(&source, false),
                [(2, "systemctl"), (3, "/proc"), (4, "flock"), (5, "setsid")],
                "{name}"
            );
        }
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
