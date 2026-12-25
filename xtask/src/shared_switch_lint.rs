use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::endless_wait_lint::{end_of_block, start_of_body};
use crate::files;
use crate::program_lint::{is_crate_or_example, is_test_file};
use crate::test_items::{Word, words};

pub const MESSAGE: &str = "one test sets this static and another test of the same program reaches it, so the two fail when they run at the same time: keep it in the test's own world, for example by giving the run that differs a program function of its own, or in a thread_local! when the test's own thread reads it";

const SETS: [&str; 5] = ["lock", "set", "store", "swap", "write"];
const RUNS_IN_ITS_OWN_PROCESS: &str = "rehearse";

#[derive(Debug, PartialEq, Eq)]
pub struct SharedAt {
    pub path: PathBuf,
    pub line: usize,
}

#[derive(Default)]
struct Items<'source> {
    bodies: BTreeMap<&'source str, BTreeSet<&'source str>>,
    tests: BTreeSet<&'source str>,
    statics: Vec<(&'source str, usize)>,
}

fn starts_with(words: &[Word<'_>], expected: &[&str]) -> bool {
    words.len() >= expected.len()
        && words
            .iter()
            .zip(expected)
            .all(|(word, text)| word.text == *text)
}

fn items<'source>(source: &str, words: &[Word<'source>]) -> Items<'source> {
    let mut items = Items::default();
    let mut is_test = false;
    let mut at = 0;
    while at < words.len() {
        let rest = &words[at..];
        if starts_with(rest, &["thread_local", "!"]) {
            let opens = start_of_body(rest);
            at += opens + end_of_block(&rest[opens..]);
        } else if starts_with(rest, &["#", "[", "test", "]"]) {
            is_test = true;
        } else if let ("fn", Some(name)) = (rest[0].text, rest.get(1)) {
            let body = &rest[start_of_body(rest)..];
            let body = &body[..end_of_block(body)];
            items
                .bodies
                .entry(name.text)
                .or_default()
                .extend(body.iter().map(|word| word.text));
            if std::mem::take(&mut is_test) {
                items.tests.insert(name.text);
            }
        } else if let ("static", Some(name)) = (rest[0].text, rest.get(1)) {
            items.statics.push((name.text, name.line_in(source)));
        }
        at += 1;
    }
    items
}

impl<'source> Items<'source> {
    fn reached_from(&self, test: &'source str) -> BTreeSet<&'source str> {
        let mut reached = BTreeSet::new();
        let mut left = vec![test];
        while let Some(name) = left.pop() {
            for word in self.bodies.get(name).into_iter().flatten() {
                if reached.insert(*word) {
                    left.push(word);
                }
            }
        }
        reached
    }
}

pub fn shared_switches(source: &str) -> Vec<usize> {
    let words = words(source);
    let items = items(source, &words);
    let reached: Vec<_> = items
        .tests
        .iter()
        .map(|test| items.reached_from(test))
        .filter(|reached| !reached.contains(RUNS_IN_ITS_OWN_PROCESS))
        .collect();
    let is_set = |name: &str| {
        words
            .windows(3)
            .any(|at| starts_with(at, &[name, "."]) && SETS.contains(&at[2].text))
    };
    items
        .statics
        .iter()
        .filter(|(name, _)| {
            is_set(name) && reached.iter().filter(|words| words.contains(name)).count() > 1
        })
        .map(|(_, line)| *line)
        .collect()
}

pub fn scan(root: &Path, sources: &[PathBuf]) -> anyhow::Result<Vec<SharedAt>> {
    let mut found = Vec::new();
    for path in sources {
        let relative = path.strip_prefix(root).unwrap_or(path);
        if !is_crate_or_example(relative) || !is_test_file(relative) {
            continue;
        }
        let lines = shared_switches(&std::fs::read_to_string(path)?);
        found.extend(lines.into_iter().map(|line| SharedAt {
            path: relative.to_path_buf(),
            line,
        }));
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let found = scan(root, &files::with_extension(root, "rs")?)?;
    if found.is_empty() {
        return Ok(());
    }
    let places: Vec<String> = found
        .iter()
        .map(|shared| format!("{}:{}", shared.path.display(), shared.line))
        .collect();
    bail!("{}: {MESSAGE}", places.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWITCH: &str = "static DIES: AtomicBool = AtomicBool::new(false);\n";
    const WORKER: &str = "fn program() { if DIES.swap(false, SeqCst) { panic!() } }\nfn work() { lane::work(program) }\n";
    const SETS_IT: &str = "#[test]\nfn a() { DIES.store(true, SeqCst); work(); }\n";
    const ONLY_WORKS: &str = "#[test]\n#[ignore]\nfn b() { work(); }\n";

    #[test]
    fn a_switch_one_test_sets_and_the_worker_of_another_reads_is_found() {
        let source = format!("{SWITCH}{WORKER}{SETS_IT}{ONLY_WORKS}");
        assert_eq!(shared_switches(&source), [1]);
    }

    #[test]
    fn a_static_that_no_second_test_can_see_changed_is_not_found() {
        let of_one_thread = format!("thread_local! {{ {SWITCH} }}\n");
        let own_process = "#[test]\nfn b() { rehearse(|| work()); }\n";
        let counter = "static MADE: AtomicU32 = AtomicU32::new(0);\nfn name() { MADE.fetch_add(1, Relaxed); }\n#[test]\nfn a() { name(); }\n#[test]\nfn b() { name(); }\n";
        for source in [
            format!("{SWITCH}{WORKER}{SETS_IT}#[test]\nfn b() {{}}\n"),
            format!("{of_one_thread}{WORKER}{SETS_IT}{ONLY_WORKS}"),
            format!("{SWITCH}{WORKER}{SETS_IT}{own_process}"),
            String::from(counter),
        ] {
            assert_eq!(shared_switches(&source), Vec::<usize>::new(), "{source}");
        }
    }

    #[test]
    fn the_error_alone_names_the_place_and_only_tests_are_read() {
        let root = tempfile::tempdir().unwrap();
        for folder in ["crates/a/tests", "crates/a/src"] {
            let folder = root.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("a.rs"),
                format!("{SWITCH}{WORKER}{SETS_IT}{ONLY_WORKS}"),
            )
            .unwrap();
        }
        files::tests::git(root.path(), &["init", "-q"]).unwrap();
        assert_eq!(
            check(root.path()).unwrap_err().to_string(),
            format!("crates/a/tests/a.rs:1: {MESSAGE}")
        );
    }
}
