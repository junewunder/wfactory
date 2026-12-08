use std::path::{Path, PathBuf};

pub const ALLOWED: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "docs/decisions.md"];

pub fn message(path: &Path) -> String {
    format!(
        "{}: docs hold only what has no other source. Put a reason in docs/decisions.md; let code, --help, a diagram or the log say the rest.",
        path.display()
    )
}

pub fn disallowed(root: &Path, markdown_files: &[PathBuf]) -> Vec<PathBuf> {
    markdown_files
        .iter()
        .map(|path| path.strip_prefix(root).unwrap_or(path).to_path_buf())
        .filter(|relative| !is_allowed(relative))
        .collect()
}

fn is_allowed(relative: &Path) -> bool {
    ALLOWED.iter().any(|allowed| relative == Path::new(allowed))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::disallowed;

    #[test]
    fn only_the_three_docs_pass() {
        let root = Path::new("/w");
        let files: Vec<PathBuf> = [
            "/w/AGENTS.md",
            "/w/CLAUDE.md",
            "/w/docs/decisions.md",
            "/w/README.md",
            "/w/crates/wf/AGENTS.md",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        assert_eq!(
            disallowed(root, &files),
            vec![
                PathBuf::from("README.md"),
                PathBuf::from("crates/wf/AGENTS.md")
            ]
        );
    }
}
