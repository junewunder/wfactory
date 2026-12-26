use std::path::{Path, PathBuf};

use anyhow::bail;
use os::System;

use super::LEAVE_OUT_ONE_TEST;
use crate::files;
use crate::test_items::{Word, attribute_end, end_of_configured, words};

const HIDDEN: &str = "these tests are compiled on Linux and not on a Mac, so a check there neither runs them nor says that it left them out";
const NO_REASON: &str =
    "these tests are ignored on a Mac with no reason, so a check there cannot say what they need";

#[derive(Debug, Default, PartialEq, Eq)]
struct Found {
    hidden: Vec<usize>,
    without_a_reason: Vec<usize>,
}

#[derive(Debug, Clone, Copy)]
struct Holds {
    on_linux: Option<bool>,
    on_a_mac: Option<bool>,
}

impl Holds {
    fn everywhere(value: Option<bool>) -> Holds {
        Holds {
            on_linux: value,
            on_a_mac: value,
        }
    }

    fn of(on: impl Fn(System) -> Option<bool>) -> Holds {
        Holds {
            on_linux: on(System::Linux),
            on_a_mac: on(System::MacOs),
        }
    }

    fn on(self, system: System) -> Option<bool> {
        match system {
            System::Linux => self.on_linux,
            System::MacOs => self.on_a_mac,
        }
    }
}

fn every(parts: &[Holds]) -> Holds {
    Holds::of(|system| {
        if parts.iter().any(|part| part.on(system) == Some(false)) {
            Some(false)
        } else {
            let all_known = parts.iter().all(|part| part.on(system).is_some());
            all_known.then_some(true)
        }
    })
}

fn opposite(part: Holds) -> Holds {
    Holds::of(|system| part.on(system).map(|holds| !holds))
}

fn some(parts: &[Holds]) -> Holds {
    let opposites: Vec<Holds> = parts.iter().copied().map(opposite).collect();
    opposite(every(&opposites))
}

fn text<'source>(words: &[Word<'source>], at: usize) -> &'source str {
    words.get(at).map_or("", |word| word.text)
}

fn condition(words: &[Word<'_>], at: &mut usize) -> Holds {
    let name = text(words, *at);
    *at += 1;
    match text(words, *at) {
        "(" => {
            *at += 1;
            let mut parts = Vec::new();
            while *at < words.len() && text(words, *at) != ")" {
                parts.push(condition(words, at));
                *at += usize::from(text(words, *at) == ",");
            }
            *at += 1;
            match (name, parts.as_slice()) {
                ("all", parts) => every(parts),
                ("any", parts) => some(parts),
                ("not", [part]) => opposite(*part),
                _ => Holds::everywhere(None),
            }
        }
        "=" => {
            let value = text(words, *at + 1).trim_matches('"');
            *at += 2;
            match name {
                "target_os" => Holds {
                    on_linux: Some(value == "linux"),
                    on_a_mac: Some(value == "macos"),
                },
                "target_vendor" => Holds {
                    on_linux: Some(value != "apple"),
                    on_a_mac: Some(value == "apple"),
                },
                "target_family" => Holds::everywhere(Some(value == "unix")),
                _ => Holds::everywhere(None),
            }
        }
        _ => Holds::everywhere(match name {
            "test" | "unix" => Some(true),
            "windows" => Some(false),
            _ => None,
        }),
    }
}

struct Attribute<'words, 'source> {
    is_inner: bool,
    words: &'words [Word<'source>],
}

impl<'words, 'source> Attribute<'words, 'source> {
    fn at(words: &'words [Word<'source>], start: usize) -> Option<(Self, usize)> {
        let end = attribute_end(words, start)?;
        let is_inner = text(words, start + 1) == "!";
        let attribute = Attribute {
            is_inner,
            words: &words[start + 2 + usize::from(is_inner)..end - 1],
        };
        Some((attribute, end))
    }

    fn condition_of(&self, name: &str) -> Option<(Holds, &'words [Word<'source>])> {
        if text(self.words, 0) != name || text(self.words, 1) != "(" {
            return None;
        }
        let mut at = 2;
        let holds = condition(self.words, &mut at);
        Some((holds, &self.words[at.min(self.words.len())..]))
    }

    fn marks_a_test(&self) -> bool {
        let path = self
            .words
            .iter()
            .position(|word| word.text == "(")
            .unwrap_or(self.words.len());
        self.words[..path]
            .last()
            .is_some_and(|word| word.text == "test")
    }

    fn ignores_on_a_mac_alone_and_gives_no_reason(&self) -> bool {
        self.condition_of("cfg_attr").is_some_and(|(holds, given)| {
            holds.on_a_mac == Some(true)
                && holds.on_linux == Some(false)
                && given.iter().enumerate().any(|(at, word)| {
                    word.text == "ignore"
                        && (text(given, at + 1) != "="
                            || text(given, at + 2).trim_matches('"').trim().is_empty())
                })
        })
    }
}

fn holds_a_test(words: &[Word<'_>]) -> bool {
    (0..words.len())
        .any(|at| Attribute::at(words, at).is_some_and(|(attribute, _)| attribute.marks_a_test()))
}

fn modules_in_files<'source>(words: &[Word<'source>]) -> Vec<&'source str> {
    words
        .windows(3)
        .filter(|three| three[0].text == "mod" && three[2].text == ";")
        .map(|three| three[1].text)
        .collect()
}

fn are_only_on_linux(conditions: &[Holds]) -> bool {
    let together = every(conditions);
    together.on_linux != Some(false) && together.on_a_mac == Some(false)
}

fn end_of_what_holds(words: &[Word<'_>], start: usize) -> usize {
    let mut depth = 0usize;
    for (at, word) in words.iter().enumerate().skip(start) {
        match word.text {
            "{" => depth += 1,
            "}" if depth == 0 => return at,
            "}" => depth -= 1,
            _ => {}
        }
    }
    words.len()
}

fn found_in(source: &str, module_holds_a_test: impl Fn(&str) -> bool) -> Found {
    let words = words(source);
    let mut found = Found::default();
    let mut before = "";
    let mut at = 0;
    while at < words.len() {
        let start = at;
        let (mut outer, mut inner) = (Vec::new(), Vec::new());
        while let Some((attribute, end)) = Attribute::at(&words, at) {
            if attribute.ignores_on_a_mac_alone_and_gives_no_reason() {
                found.without_a_reason.push(words[at].line_in(source));
            }
            if let Some((holds, _)) = attribute.condition_of("cfg") {
                let of = if attribute.is_inner {
                    &mut inner
                } else {
                    &mut outer
                };
                of.push(holds);
            }
            at = end;
        }
        if at == start {
            before = words[at].text;
            at += 1;
            continue;
        }
        let end = if are_only_on_linux(&inner) {
            end_of_what_holds(&words, at)
        } else if are_only_on_linux(&outer) {
            end_of_configured(&words, at, before)
        } else {
            continue;
        };
        let covered = &words[start..end];
        if holds_a_test(covered)
            || modules_in_files(covered)
                .into_iter()
                .any(&module_holds_a_test)
        {
            found.hidden.push(words[start].line_in(source));
        }
        at = end.max(at);
    }
    found
}

fn may_be_the_module(file: &Path, name: &str, other: &Path) -> bool {
    let beside = file.parent().unwrap_or(Path::new(""));
    [beside.to_path_buf(), file.with_extension("")]
        .iter()
        .map(|folder| folder.join(name))
        .any(|module| other.with_extension("") == module || other.starts_with(&module))
}

fn scan(root: &Path, sources: &[PathBuf]) -> anyhow::Result<Vec<String>> {
    let mut texts = Vec::new();
    for path in sources {
        let relative = path.strip_prefix(root).unwrap_or(path);
        texts.push((relative, std::fs::read_to_string(path)?));
    }
    let mut hidden = Vec::new();
    let mut without_a_reason = Vec::new();
    for (file, source) in &texts {
        let module_holds_a_test = |name: &str| {
            texts.iter().any(|(other, text)| {
                other != file && may_be_the_module(file, name, other) && holds_a_test(&words(text))
            })
        };
        if !source.contains("cfg") {
            continue;
        }
        let found = found_in(source, module_holds_a_test);
        let place = |line: usize| format!("{}:{line}", file.display());
        hidden.extend(found.hidden.into_iter().map(place));
        without_a_reason.extend(found.without_a_reason.into_iter().map(place));
    }
    Ok([(hidden, HIDDEN), (without_a_reason, NO_REASON)]
        .into_iter()
        .filter(|(places, _)| !places.is_empty())
        .map(|(places, why)| {
            format!(
                "{}: {why}. Take the cfg away and {LEAVE_OUT_ONE_TEST}",
                places.join(", ")
            )
        })
        .collect())
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let wrong = scan(root, &files::with_extension(root, "rs")?)?;
    if wrong.is_empty() {
        return Ok(());
    }
    bail!("{}", wrong.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: &str = "target_os = \"linux\"";

    fn hidden_in(source: &str) -> Vec<usize> {
        found_in(source, |_| false).hidden
    }

    #[test]
    fn tests_a_mac_would_not_compile_are_found_whatever_holds_them() {
        for (what, source, line) in [
            (
                "a file",
                format!("#![cfg({LINUX})]\n#![allow(a)]\nfn helps() {{}}\n#[test]\nfn a() {{}}\n"),
                1,
            ),
            (
                "a module",
                format!(
                    "fn b() {{}}\n#[cfg(test)]\n#[cfg({LINUX})]\nmod tests {{\n#[test]\nfn a() {{}} }}\n"
                ),
                2,
            ),
            (
                "a module from within",
                format!("mod tests {{\n#![cfg({LINUX})]\n#[test]\nfn a() {{}} }}\n"),
                2,
            ),
            (
                "one test",
                format!("mod tests {{\n#[test]\n#[cfg({LINUX})]\nfn a() {{}} }}\n"),
                2,
            ),
            (
                "a test of another harness",
                format!("#[cfg({LINUX})]\n#[tokio::test(flavor = \"b\")]\nasync fn a() {{}}\n"),
                1,
            ),
            (
                "a macro",
                format!(
                    "macro_rules! each {{ ($($case:ident,)+) => {{\n#[cfg({LINUX})]\nmod systemd {{ $(#[test]\nfn $case() {{}})+ }} }}; }}\n"
                ),
                2,
            ),
        ] {
            assert_eq!(hidden_in(&source), [line], "{what}: {source}");
        }
    }

    #[test]
    fn a_condition_hides_a_test_only_where_it_can_hold_on_linux_and_never_on_a_mac() {
        for (condition, hides) in [
            ("target_os = \"linux\"", true),
            ("not(target_os = \"macos\")", true),
            ("not(target_vendor = \"apple\")", true),
            ("any(target_os = \"linux\", target_os = \"android\")", true),
            ("all(test, target_os = \"linux\", feature = \"b\")", true),
            ("target_os = \"macos\"", false),
            ("any(target_os = \"linux\", target_os = \"macos\")", false),
            ("any(target_os = \"linux\", feature = \"b\")", false),
            ("not(target_os = \"linux\")", false),
            ("unix", false),
            ("test", false),
            ("windows", false),
            ("feature = \"b\"", false),
        ] {
            let source = format!("#[cfg({condition})]\n#[test]\nfn a() {{}}\n");
            assert_eq!(!hidden_in(&source).is_empty(), hides, "{condition}");
        }
    }

    #[test]
    fn a_helper_for_linux_and_a_test_that_is_ignored_with_a_reason_are_left_alone() {
        let source = format!(
            "#[cfg({LINUX})]\nfn helps() {{}}\n#[cfg({LINUX})]\nuse a::b;\n#[test]\n#[cfg_attr(not({LINUX}), ignore = \"reads /proc\")]\nfn a() {{}}\n"
        );
        assert_eq!(found_in(&source, |_| false), Found::default());
    }

    #[test]
    fn a_test_ignored_on_a_mac_alone_gives_its_reason() {
        for (ignored, refused) in [
            ("ignore", true),
            ("ignore = \" \"", true),
            ("ignore = \"reads /proc\"", false),
            ("allow(a), ignore", true),
            ("allow(a)", false),
        ] {
            let source = format!("#[test]\n#[cfg_attr(not({LINUX}), {ignored})]\nfn a() {{}}\n");
            let lines = found_in(&source, |_| false).without_a_reason;
            assert_eq!(!lines.is_empty(), refused, "{ignored}");
        }
    }

    #[test]
    fn a_module_in_a_file_of_its_own_is_refused_when_it_holds_a_test_and_the_message_says_what_to_do()
     {
        let root = tempfile::tempdir().unwrap();
        let write = |file: &str, text: &str| {
            let path = root.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        };
        let sources = [
            write(
                "a/src/lib.rs",
                &format!("#[cfg({LINUX})]\nmod tested;\n\n#[cfg({LINUX})]\nmod plain;\n"),
            ),
            write("a/src/tested.rs", "mod below;\n"),
            write("a/src/tested/below.rs", "#[test]\nfn a() {}\n"),
            write("a/src/plain.rs", "fn a() {}\n"),
        ];
        let wrong = scan(root.path(), &sources).unwrap();
        let [told] = wrong.as_slice() else {
            panic!("{wrong:?}")
        };
        assert!(told.starts_with("a/src/lib.rs:1: "), "{told}");
        assert!(told.contains(HIDDEN), "{told}");
        assert!(told.contains(LEAVE_OUT_ONE_TEST), "{told}");
    }
}
