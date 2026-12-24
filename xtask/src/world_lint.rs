use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::files;
use crate::program_lint::is_crate_or_example;
use crate::test_items::words;

const NAMES_A_BUILT_PROGRAM: &str = "CARGO_BIN_EXE_";
const STARTS_ANOTHER: [&str; 7] = [
    "\"bash\"",
    "\"env\"",
    "\"nohup\"",
    "\"setsid\"",
    "\"sh\"",
    "\"systemd-run\"",
    "\"timeout\"",
];
const NAMES_CARGO: &str = "\"CARGO\"";

pub const MESSAGE: &str = "a test starts a program that may be a factory, so its jobs would take the admission lock the machine's real lanes need and be counted with their jobs: start it with test_services::command_in_world(program, folder), where folder is the test's own";

#[derive(Debug, PartialEq, Eq)]
pub struct StartedAt {
    pub path: PathBuf,
    pub line: usize,
}

pub fn started_in_the_machines_world(source: &str) -> Vec<usize> {
    let words = words(source);
    let starts = |at: usize| {
        ["Command", ":", ":", "new", "("]
            .iter()
            .enumerate()
            .all(|(after, text)| words.get(at + after).is_some_and(|word| word.text == *text))
    };
    (0..words.len())
        .filter(|at| starts(*at))
        .filter(|at| {
            let program = &words[at + 5..];
            let ends = program
                .iter()
                .position(|word| word.text == ")")
                .unwrap_or(program.len());
            match program.first() {
                Some(word) if word.text.starts_with('"') => STARTS_ANOTHER.contains(&word.text),
                Some(_) => !program[..ends].iter().any(|word| word.text == NAMES_CARGO),
                None => false,
            }
        })
        .map(|at| words[at].line_in(source))
        .collect()
}

fn is_given_built_programs(relative: &Path) -> bool {
    is_crate_or_example(relative)
        && relative
            .components()
            .nth(2)
            .is_some_and(|part| part.as_os_str() == "tests")
}

fn package(relative: &Path) -> PathBuf {
    relative.components().take(2).collect()
}

pub fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<StartedAt>> {
    let mut tests = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        if is_given_built_programs(relative) {
            tests.push((relative.to_path_buf(), std::fs::read_to_string(path)?));
        }
    }
    let with_a_program: BTreeSet<PathBuf> = tests
        .iter()
        .filter(|(_, source)| source.contains(NAMES_A_BUILT_PROGRAM))
        .map(|(relative, _)| package(relative))
        .collect();
    Ok(tests
        .iter()
        .filter(|(relative, _)| with_a_program.contains(&package(relative)))
        .flat_map(|(relative, source)| {
            started_in_the_machines_world(source)
                .into_iter()
                .map(|line| StartedAt {
                    path: relative.clone(),
                    line,
                })
        })
        .collect())
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for started in &found {
        eprintln!("{}:{}", started.path.display(), started.line);
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{MESSAGE, StartedAt, scan, started_in_the_machines_world};

    #[test]
    fn a_built_program_started_by_itself_through_a_name_or_by_another_program_is_found() {
        let source = r#"
Command::new(env!("CARGO_BIN_EXE_wf")).output();
std::process::Command::new(
    FACTORY,
);
Command::new(&self.exe);
Command::new("timeout").arg(FACTORY);
Command::new("sh").arg("mcp.sh");
"#;
        assert_eq!(started_in_the_machines_world(source), vec![2, 3, 6, 7, 8]);
        assert!(MESSAGE.contains("test_services::command_in_world"));
    }

    #[test]
    fn a_program_in_its_world_a_plain_tool_cargo_and_a_quoted_line_are_not_found() {
        let source = r##"
command_in_world(env!("CARGO_BIN_EXE_wf"), dir.path());
command_in_world("timeout", dir.path());
Command::new("git").args(["init"]);
Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
let code = r#"Command::new(FACTORY)"#;
"##;
        assert!(started_in_the_machines_world(source).is_empty());
    }

    #[test]
    fn a_scan_reads_every_integration_test_of_a_package_whose_tests_name_a_program_it_builds() {
        let root = tempfile::tempdir().unwrap();
        let write = |relative: &str, source: &str| {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, source).unwrap();
            path
        };
        let starts = "\nCommand::new(program);\n";
        let files = vec![
            write("crates/a/tests/support/mod.rs", starts),
            write(
                "crates/a/tests/t.rs",
                "const A: &str = env!(\"CARGO_BIN_EXE_a\");\n",
            ),
            write("crates/a/src/lib.rs", starts),
            write("crates/a/src/unit/tests.rs", starts),
            write("crates/b/tests/t.rs", starts),
        ];
        assert_eq!(
            scan(root.path(), &files).unwrap(),
            [StartedAt {
                path: PathBuf::from("crates/a/tests/support/mod.rs"),
                line: 2,
            }]
        );
    }
}
