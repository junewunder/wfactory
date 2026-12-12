use std::path::{Path, PathBuf};

pub const NAMERS: [&str; 3] = [
    "crates/tracker/src/branches.rs",
    "crates/lane/src/old_spelling.rs",
    "crates/store/src/schema.rs",
];

pub const BUILT_NAMES: [&str; 4] = ["wf/unit-", "wf/issue-", "refs/heads/wf/", "\"wf/{"];

pub const MESSAGE: &str = "a unit's branch name is built only by tracker::branch_of, so every work tree and the remote know a unit by one name: call lane::unit_branch(store, unit), or tracker::BRANCH_PREFIX to list them all";

#[derive(Debug, PartialEq, Eq)]
pub struct BuiltAt {
    pub path: PathBuf,
    pub line: usize,
    pub found: &'static str,
}

pub fn built_names(source: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for (at, line) in source.lines().enumerate() {
        for name in BUILT_NAMES {
            if line.contains(name) {
                found.push((at + 1, name));
            }
        }
    }
    found
}

fn is_source(relative: &Path) -> bool {
    let mut parts = relative.components().map(|part| part.as_os_str());
    matches!(
        (
            parts.next().and_then(|top| top.to_str()),
            parts.next(),
            parts.next().and_then(|dir| dir.to_str())
        ),
        (Some("crates" | "examples"), Some(_), Some("src"))
    )
}

pub fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<BuiltAt>> {
    let mut found = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        if !is_source(relative) || NAMERS.iter().any(|namer| relative == Path::new(namer)) {
            continue;
        }
        let source = std::fs::read_to_string(path)?;
        for (line, name) in built_names(&source) {
            found.push(BuiltAt {
                path: relative.to_path_buf(),
                line,
                found: name,
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{built_names, is_source};

    #[test]
    fn a_branch_name_built_by_hand_is_found() {
        assert_eq!(
            built_names("let a = 1;\nlet b = format!(\"wf/unit-{id}\");\n"),
            vec![(2, "wf/unit-")]
        );
        assert_eq!(
            built_names("git push origin \"wf/{name}\""),
            vec![(1, "\"wf/{")]
        );
        assert!(built_names("const FILE: &str = \"wf/machine.toml\";").is_empty());
    }

    #[test]
    fn only_crate_and_example_sources_are_read() {
        assert!(is_source(Path::new("crates/lane/src/run.rs")));
        assert!(is_source(Path::new("examples/toy/src/lib.rs")));
        assert!(!is_source(Path::new("crates/lane/tests/run.rs")));
        assert!(!is_source(Path::new("xtask/src/branch_lint.rs")));
    }
}
