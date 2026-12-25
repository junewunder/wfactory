use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::bail;
use regex::Regex;

use crate::files;
use crate::program_lint::{is_crate_or_example, is_test_file};
use crate::test_items::{Word, regions, words};

pub const MESSAGE: &str = "a test waits for a condition with no end, so one that never comes holds up the whole check: in Rust wait with test_services::until(what, condition), in a script a test writes with test_services::wait_in_sh!(until condition, what), and in a .sh file or a program its crate's build script compiles, which can use neither, stop after some minutes and say what it waited for";

const ONLY_WAITS: [&str; 4] = ["sleep", "yield_now", "spin_loop", "park"];
const MAY_BOUND_A_CONDITION: [&str; 3] = ["<", ">", "let"];
const NO_CONDITION: [&str; 2] = [":", "true"];
const ENDS_A_SCRIPT_LOOP: &str = r"\b(exit|break|return)\b";
const LOOKS_AGAIN_WITHIN_A_SECOND: &str = r"\bsleep 0?\.\d";
const CRATES_FOR_TESTS: &str = "test-";
const SCRIPT_LOOP: &str = r"(?s)\b(?:while|until)\s+([^\n]*?)\s*[;\n]\s*do\b(.*?)\bdone\b";

struct Patterns {
    script_loop: Option<Regex>,
    ends: Option<Regex>,
    looks_again: Option<Regex>,
}

static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
    script_loop: Regex::new(SCRIPT_LOOP).ok(),
    ends: Regex::new(ENDS_A_SCRIPT_LOOP).ok(),
    looks_again: Regex::new(LOOKS_AGAIN_WITHIN_A_SECOND).ok(),
});

#[derive(Debug, PartialEq, Eq)]
pub struct WaitsAt {
    pub path: PathBuf,
    pub line: usize,
}

fn in_a_script(script: &str) -> Vec<usize> {
    let Patterns {
        script_loop: Some(script_loop),
        ends: Some(ends),
        looks_again: Some(looks_again),
    } = &*PATTERNS
    else {
        return Vec::new();
    };
    let unescaped = script.replace("\\n", " \n");
    script_loop
        .captures_iter(&unescaped)
        .filter(|found| {
            !NO_CONDITION.contains(&&found[1])
                && looks_again.is_match(&found[2])
                && !ends.is_match(&found[2])
        })
        .filter_map(|found| Some(script[..found.get(0)?.start()].matches('\n').count()))
        .collect()
}

pub fn end_of_block(words: &[Word<'_>]) -> usize {
    let mut depth = 0usize;
    words
        .iter()
        .position(|word| {
            match word.text {
                "{" => depth += 1,
                "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0
        })
        .unwrap_or(words.len())
}

pub fn start_of_body(words: &[Word<'_>]) -> usize {
    let mut depth = 0usize;
    words
        .iter()
        .position(|word| {
            match word.text {
                "(" | "[" => depth += 1,
                ")" | "]" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && word.text == "{"
        })
        .unwrap_or(words.len())
}

fn only_waits(from_the_while: &[Word<'_>]) -> bool {
    let (condition, rest) = from_the_while.split_at(start_of_body(from_the_while));
    let body = &rest[..end_of_block(rest)];
    let holds =
        |words: &[Word<'_>], any: &[&str]| words.iter().any(|word| any.contains(&word.text));
    !holds(condition, &MAY_BOUND_A_CONDITION)
        && holds(body, &ONLY_WAITS)
        && body.iter().filter(|word| word.text == ";").count() <= 1
}

pub fn endless_waits(source: &str, whole_file_is_tests: bool) -> Vec<usize> {
    let words = words(source);
    let tests = regions(source).tests;
    let in_a_test =
        |word: &Word<'_>| whole_file_is_tests || tests.iter().any(|region| word.starts_in(region));
    words
        .iter()
        .enumerate()
        .filter(|(_, word)| in_a_test(word))
        .flat_map(|(at, word)| {
            let line = || word.line_in(source);
            if word.text == "while" && only_waits(&words[at..]) {
                vec![line()]
            } else if word.text.ends_with(['"', '#']) && word.text.contains("sleep") {
                in_a_script(word.text)
                    .into_iter()
                    .map(|down| line() + down)
                    .collect()
            } else {
                Vec::new()
            }
        })
        .collect()
}

pub fn is_only_for_tests(relative: &Path) -> bool {
    let of_a_crate = relative.components().nth(1);
    is_test_file(relative)
        || of_a_crate
            .and_then(|name| name.as_os_str().to_str())
            .is_some_and(|name| name.starts_with(CRATES_FOR_TESTS))
}

pub fn scan(root: &Path, sources: &[PathBuf], scripts: &[PathBuf]) -> anyhow::Result<Vec<WaitsAt>> {
    let mut found = Vec::new();
    for path in sources.iter().chain(scripts) {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let is_test = is_only_for_tests(relative);
        let is_script = path.extension().is_some_and(|extension| extension == "sh");
        if !is_crate_or_example(relative) || (is_script && !is_test) {
            continue;
        }
        let text = std::fs::read_to_string(path)?;
        let lines = if is_script {
            in_a_script(&text)
                .into_iter()
                .map(|down| down + 1)
                .collect()
        } else {
            endless_waits(&text, is_test)
        };
        found.extend(lines.into_iter().map(|line| WaitsAt {
            path: relative.to_path_buf(),
            line,
        }));
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let sources = files::with_extension(root, "rs")?;
    let scripts = files::with_extension(root, "sh")?;
    let found = scan(root, &sources, &scripts)?;
    if found.is_empty() {
        return Ok(());
    }
    let places: Vec<String> = found
        .iter()
        .map(|waits| format!("{}:{}", waits.path.display(), waits.line))
        .collect();
    bail!("{}: {MESSAGE}", places.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_with_no_end_is_found_in_rust_and_in_the_scripts_a_test_writes() {
        let source = r##"
while !path.exists() {
    std::thread::sleep(LOOK);
}
while recorded.load(Ordering::SeqCst) == 0 { std::thread::yield_now(); }
while names.iter().any(|name| { left(name) }) { sleep(LOOK) }
let script = r#"#!/bin/sh
until [ "$(merged "$3")" -ge 2 ]; do sleep 0.05; done
"#;
let other = "echo on\nwhile [ -e hold ]; do touch second; sleep .1; done";
let split = "until test -e go\ndo\n  sleep 0.2\ndone";
"##;
        assert_eq!(endless_waits(source, true), [2, 5, 6, 8, 10, 11]);
        assert!(endless_waits(source, false).is_empty());
        let in_a_module = format!("#[cfg(test)]\nmod tests {{ fn f() {{{source}}} }}");
        assert_eq!(endless_waits(&in_a_module, false).len(), 6);
    }

    #[test]
    fn a_wait_that_ends_a_loop_that_works_and_a_quoted_command_are_not_found() {
        let source = r##"
while !done() {
    assert!(began.elapsed() < PATIENCE, "still waiting");
    std::thread::sleep(LOOK);
}
while Instant::now() < deadline { std::thread::sleep(LOOK); }
while let Some(next) = queue.pop() { std::thread::sleep(next); }
while lanes_work() { lander.round(); std::thread::sleep(LOOK); }
let runs_until_killed = "trap 'exit 0' TERM; while :; do sleep 0.1; done";
let ends = "until [ -e go ]; do [ $((i += 1)) -lt 99 ] || exit 1; sleep 0.1; done";
let bounded = "for _ in $(seq 600); do [ -e go ] && exit 0; sleep 0.1; done";
let what_an_agent_typed = "until curl -s localhost:8000; do sleep 1; done";
let reads = "while read -r line; do echo \"$line\"; done";
"##;
        assert_eq!(endless_waits(source, true), Vec::<usize>::new());
    }

    #[test]
    fn a_scan_reads_the_crates_that_only_tests_use() {
        let root = tempfile::tempdir().unwrap();
        let sources = ["crates/test-a/program/main.rs", "crates/a/src/main.rs"].map(|relative| {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "while !gone() { sleep(LOOK); }\n").unwrap();
            path
        });
        assert_eq!(
            scan(root.path(), &sources, &[]).unwrap(),
            [WaitsAt {
                path: "crates/test-a/program/main.rs".into(),
                line: 1
            }]
        );
    }

    #[test]
    fn the_error_alone_names_every_place() {
        let root = tempfile::tempdir().unwrap();
        let tests = root.path().join("crates/a/tests");
        std::fs::create_dir_all(&tests).unwrap();
        let endless = "\nwhile !gone() { sleep(LOOK); }\n";
        std::fs::write(tests.join("a.rs"), endless.repeat(2)).unwrap();
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        assert_eq!(
            check(root.path()).unwrap_err().to_string(),
            format!("crates/a/tests/a.rs:2, crates/a/tests/a.rs:4: {MESSAGE}")
        );
    }

    #[test]
    fn a_scan_reads_the_scripts_of_tests_and_no_others() {
        let root = tempfile::tempdir().unwrap();
        let endless = "#!/bin/sh\nuntil [ -e go ]; do sleep 0.1; done\n";
        let write = |relative: &str| {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, endless).unwrap();
            path
        };
        let scripts = [
            "crates/a/tests/gh.sh",
            "crates/a/src/run.sh",
            "tools/tests/t.sh",
        ]
        .map(write);
        assert_eq!(
            scan(root.path(), &[], &scripts).unwrap(),
            [WaitsAt {
                path: "crates/a/tests/gh.sh".into(),
                line: 2
            }]
        );
    }
}
