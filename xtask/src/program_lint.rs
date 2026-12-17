use std::path::{Path, PathBuf};

pub const HELPER: &str = "crates/test-services/src/lib.rs";

pub const SETTERS: [&str; 3] = ["from_mode(", "set_mode(", ".mode("];

pub const MESSAGE: &str = "a test that writes a program it runs writes it with test_services::write_program, so no write handle on it can leak into a fork made by another test's thread and fail the run with Text file busy (#294); to change only a mode, call test_services::chmod";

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

fn sets_a_runnable_mode(line: &str) -> bool {
    SETTERS.iter().any(|setter| {
        line.match_indices(setter).any(|(at, _)| {
            let arguments = &line[at + setter.len()..];
            let arguments = arguments.split(')').next().unwrap_or(arguments);
            octal_literals(arguments).any(|mode| mode & 0o111 != 0)
        })
    })
}

pub fn runnable_modes_in_tests(source: &str, whole_file_is_tests: bool) -> Vec<usize> {
    let mut in_tests = whole_file_is_tests;
    let mut found = Vec::new();
    for (at, line) in source.lines().enumerate() {
        in_tests |= line.trim() == "#[cfg(test)]";
        if in_tests && sets_a_runnable_mode(line) {
            found.push(at + 1);
        }
    }
    found
}

fn is_test_file(relative: &Path) -> bool {
    relative
        .components()
        .any(|part| part.as_os_str() == "tests")
}

fn is_crate_or_example(relative: &Path) -> bool {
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
        if !is_crate_or_example(relative) || relative == Path::new(HELPER) {
            continue;
        }
        let source = std::fs::read_to_string(path)?;
        for line in runnable_modes_in_tests(&source, is_test_file(relative)) {
            found.push(WrittenAt {
                path: relative.to_path_buf(),
                line,
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{is_test_file, runnable_modes_in_tests};

    #[test]
    fn a_runnable_mode_set_by_hand_in_a_test_is_found() {
        let source = "let a = 1;\nstd::fs::set_permissions(&p, Permissions::from_mode(0o755)).unwrap();\nPermissionsExt::set_mode(&mut permissions, 0o7_00);\nOpenOptions::new().mode(0o744);\n";
        assert_eq!(runnable_modes_in_tests(source, true), vec![2, 3, 4]);
    }

    #[test]
    fn a_mode_without_a_run_bit_or_a_mode_read_is_not_found() {
        let source = "set_permissions(&p, Permissions::from_mode(0o644));\nassert_eq!(meta.permissions().mode() & 0o777, 0o755);\nset_mode(&mut permissions, 0o000);\n";
        assert!(runnable_modes_in_tests(source, true).is_empty());
    }

    #[test]
    fn only_test_code_is_read() {
        let source = "fn install() { set_permissions(p, from_mode(0o755)); }\n#[cfg(test)]\nmod tests {\n    fn t() { set_permissions(p, from_mode(0o755)); }\n}\n";
        assert_eq!(runnable_modes_in_tests(source, false), vec![4]);
        assert!(is_test_file(Path::new("crates/lane/tests/run.rs")));
        assert!(!is_test_file(Path::new("crates/lane/src/run.rs")));
    }
}
