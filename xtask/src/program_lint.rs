use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::files;

pub const SETTERS: [&str; 3] = ["from_mode(", "set_mode(", ".mode("];

pub const ALWAYS_FOUND: [&str; 2] = ["\"chmod\"", "set_executable("];

pub const WRITERS: [&str; 2] = ["fs::write(", "File::create("];

pub const MESSAGE: &str = "a test that writes a program it runs writes it with os::write_program (os::write_program_with_mode for another mode), so no write handle on it can leak into a fork made by another test's thread and fail the run with Text file busy (#294)";

#[derive(Debug, PartialEq, Eq)]
pub struct WrittenAt {
    pub path: PathBuf,
    pub line: usize,
}

fn octal_literals(text: &str) -> impl Iterator<Item = u32> + '_ {
    text.match_indices("0o").filter_map(move |(at, _)| {
        let digits: String = text[at + 2..]
            .chars()
            .take_while(|c| c.is_digit(8) || *c == '_')
            .filter(|c| *c != '_')
            .collect();
        u32::from_str_radix(&digits, 8).ok()
    })
}

fn arguments(text: &str) -> &str {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return &text[..at],
            ')' => depth -= 1,
            _ => {}
        }
    }
    text
}

fn line_at(source: &str, offset: usize) -> usize {
    source[..offset].matches('\n').count() + 1
}

fn tests_start(source: &str, whole_file_is_tests: bool) -> Option<usize> {
    if whole_file_is_tests {
        return Some(0);
    }
    let mut offset = 0;
    let mut lines = source.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        let opens_a_module = lines.peek().is_some_and(|next| {
            next.trim_start()
                .trim_start_matches("pub ")
                .starts_with("mod ")
        });
        if trimmed.starts_with("#[cfg(")
            && trimmed.contains("test")
            && !trimmed.contains("not(test")
            && opens_a_module
        {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

pub fn programs_written_by_hand(source: &str, whole_file_is_tests: bool) -> Vec<usize> {
    let Some(start) = tests_start(source, whole_file_is_tests) else {
        return Vec::new();
    };
    let tests = &source[start..];
    let mut found: Vec<usize> = SETTERS
        .iter()
        .flat_map(|setter| {
            tests.match_indices(setter).filter_map(move |(at, _)| {
                octal_literals(arguments(&tests[at + setter.len()..]))
                    .any(|mode| mode & 0o111 != 0)
                    .then_some(at)
            })
        })
        .chain(WRITERS.iter().flat_map(|writer| {
            tests.match_indices(writer).filter_map(move |(at, _)| {
                arguments(&tests[at + writer.len()..])
                    .contains("\"#!")
                    .then_some(at)
            })
        }))
        .chain(
            ALWAYS_FOUND
                .iter()
                .flat_map(|needle| tests.match_indices(needle).map(|(at, _)| at)),
        )
        .map(|at| line_at(source, start + at))
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

pub fn is_test_file(relative: &Path) -> bool {
    relative
        .components()
        .any(|part| part.as_os_str() == "tests")
        || relative.file_stem().is_some_and(|stem| stem == "tests")
}

pub fn is_crate_or_example(relative: &Path) -> bool {
    matches!(
        relative
            .components()
            .next()
            .and_then(|top| top.as_os_str().to_str()),
        Some("crates" | "examples")
    )
}

pub fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<WrittenAt>> {
    let mut found = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        if !is_crate_or_example(relative) {
            continue;
        }
        let source = std::fs::read_to_string(path)?;
        for line in programs_written_by_hand(&source, is_test_file(relative)) {
            found.push(WrittenAt {
                path: relative.to_path_buf(),
                line,
            });
        }
    }
    Ok(found)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for written in &found {
        eprintln!("{}:{}", written.path.display(), written.line);
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{WrittenAt, is_test_file, programs_written_by_hand, scan};

    #[test]
    fn a_runnable_mode_set_by_hand_in_a_test_is_found() {
        let source = "let a = 1;\nstd::fs::set_permissions(&p, Permissions::from_mode(0o755)).unwrap();\nPermissionsExt::set_mode(&mut permissions, 0o7_00);\nOpenOptions::new().mode(0o744);\n";
        assert_eq!(programs_written_by_hand(source, true), vec![2, 3, 4]);
    }

    #[test]
    fn a_mode_split_over_lines_or_built_from_a_read_mode_is_found() {
        let source = "set_permissions(\n    p,\n    Permissions::from_mode(\n        0o755,\n    ),\n);\nset_mode(&mut p, p.mode() | 0o111);\n";
        assert_eq!(programs_written_by_hand(source, true), vec![3, 7]);
    }

    #[test]
    fn chmod_run_by_hand_and_a_set_executable_helper_are_found() {
        let source = "Command::new(\"chmod\").arg(\"+x\");\nsuper::set_executable(&p);\n";
        assert_eq!(programs_written_by_hand(source, true), vec![1, 2]);
    }

    #[test]
    fn a_script_written_in_place_is_found_wherever_its_mode_came_from() {
        let source = "std::fs::write(\n    dir.join(\"gh\"),\n    \"#!/bin/sh\\nexit 1\\n\",\n)\n.unwrap();\nfs::write(&p, format!(\"#!/bin/sh\\n{body}\")).unwrap();\nstd::fs::write(&p, \"plain\").unwrap();\n";
        assert_eq!(programs_written_by_hand(source, true), vec![1, 6]);
    }

    #[test]
    fn a_mode_without_a_run_bit_or_a_mode_read_is_not_found() {
        let source = "set_permissions(&p, Permissions::from_mode(0o644));\nassert_eq!(meta.permissions().mode() & 0o777, 0o755);\nset_mode(&mut permissions, 0o000);\nos::write_program_with_mode(&p, \"\", 0o700);\n";
        assert!(programs_written_by_hand(source, true).is_empty());
    }

    #[test]
    fn only_test_code_is_read() {
        let source = "#[cfg(test)]\nfn seam() {}\n#[cfg(not(test))]\nmod real {}\nfn install() { set_permissions(p, from_mode(0o755)); }\n#[cfg(all(test, unix))]\nmod tests {\n    fn t() { set_permissions(p, from_mode(0o755)); }\n}\n";
        assert_eq!(programs_written_by_hand(source, false), vec![8]);
        assert!(is_test_file(Path::new("crates/lane/tests/run.rs")));
        assert!(is_test_file(Path::new("crates/wf/src/install/tests.rs")));
        assert!(!is_test_file(Path::new("crates/lane/src/run.rs")));
    }

    #[test]
    fn a_scan_reads_crate_and_example_tests_and_names_each_line() {
        let root = tempfile::tempdir().unwrap();
        let write = |relative: &str| {
            let path = root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "\nsuper::set_executable(&p);\n").unwrap();
            path
        };
        let files = vec![
            write("crates/a/tests/t.rs"),
            write("examples/b/src/tests.rs"),
            write("crates/a/src/lib.rs"),
            write("xtask/tests/t.rs"),
        ];
        let found = scan(root.path(), &files).unwrap();
        let at = |path: &str| WrittenAt {
            path: PathBuf::from(path),
            line: 2,
        };
        assert_eq!(
            found,
            vec![at("crates/a/tests/t.rs"), at("examples/b/src/tests.rs")]
        );
    }
}
