use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::files;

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

pub fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<BuiltAt>> {
    let mut found = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        if !files::is_source(relative) || NAMERS.iter().any(|namer| relative == Path::new(namer)) {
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

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for built in &found {
        eprintln!("{}:{}: {}", built.path.display(), built.line, built.found);
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::built_names;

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
}
