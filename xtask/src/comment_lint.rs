use std::path::{Path, PathBuf};

use anyhow::bail;
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

use crate::files;

pub const MESSAGE: &str = "comments are not allowed in this repo. Say it with a name, a type, a test or an error message. The reason for a change goes in its commit message.";

#[derive(Debug, PartialEq, Eq)]
pub struct CommentAt {
    pub path: PathBuf,
    pub line: usize,
}

pub fn comment_lines(source: &str) -> Vec<usize> {
    let start = strip_shebang(source).unwrap_or(0);
    let mut offset = start;
    let mut lines = Vec::new();
    for token in tokenize(&source[start..], FrontmatterAllowed::Yes) {
        let is_comment = matches!(
            token.kind,
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        );
        if is_comment {
            lines.push(line_of(source, offset));
        }
        offset += token.len as usize;
    }
    lines
}

pub fn line_of(source: &str, offset: usize) -> usize {
    source.as_bytes()[..offset]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

pub fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<CommentAt>> {
    let mut found = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(path)
            .map_err(|error| anyhow::anyhow!("cannot read {}: {error}", path.display()))?;
        for line in comment_lines(&source) {
            let relative = path.strip_prefix(root).unwrap_or(path).to_path_buf();
            found.push(CommentAt {
                path: relative,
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
    for comment in &found {
        eprintln!("{}:{}", comment.path.display(), comment.line);
    }
    bail!(MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::comment_lines;

    #[test]
    fn a_string_holding_two_slashes_is_not_a_comment() {
        assert!(comment_lines("fn main() { let url = \"https://example.org\"; }").is_empty());
    }

    #[test]
    fn a_raw_string_holding_a_block_opener_is_not_a_comment() {
        assert!(comment_lines("const S: &str = r#\"/* not a comment\"#;").is_empty());
    }

    #[test]
    fn a_line_comment_fails() {
        assert_eq!(comment_lines("fn a() {}\n// note\n"), vec![2]);
    }

    #[test]
    fn a_block_comment_fails() {
        assert_eq!(comment_lines("fn a() {}\n\nfn b() { /* note */ }"), vec![3]);
    }

    #[test]
    fn an_outer_doc_comment_fails() {
        assert_eq!(comment_lines("/// note\nfn a() {}"), vec![1]);
    }

    #[test]
    fn an_inner_doc_comment_fails() {
        assert_eq!(comment_lines("//! note\nfn a() {}"), vec![1]);
    }

    #[test]
    fn an_inner_attribute_is_not_a_shebang_and_not_a_comment() {
        assert!(comment_lines("#![forbid(unsafe_code)]\nfn a() {}").is_empty());
    }
}
