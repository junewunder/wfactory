use crate::apps::{APPS, ReadAs};
use crate::markdown;
use crate::paths::{joined, parent};

pub const IMPORT_HOPS: usize = 4;

pub fn is_read_by_an_app(path: &str) -> bool {
    APPS.iter()
        .filter_map(|rules| rules.row_for(path))
        .any(|(row, _)| !matches!(row.read_as, ReadAs::Nothing(_)))
}

pub fn path_from(file: &str, to: &str) -> Option<String> {
    (!to.starts_with(['/', '~'])).then(|| joined(parent(file), to))?
}

pub fn imported_by(file: &str, text: &str) -> Vec<String> {
    markdown::imports(text)
        .iter()
        .filter_map(|to| path_from(file, to))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{imported_by, is_read_by_an_app};

    #[test]
    fn the_files_an_app_reads_are_known_by_their_paths() {
        for read in [
            "CLAUDE.md",
            "crates/a/AGENTS.md",
            ".claude/rules/a.md",
            ".claude/skills/a/SKILL.md",
            ".cursor/rules/a.mdc",
            ".cursorrules",
        ] {
            assert!(is_read_by_an_app(read), "{read}");
        }
        for not_read in [
            "README.md",
            "docs/a.md",
            ".cursor/rules/a.md",
            "CLAUDE.md.rs",
        ] {
            assert!(!is_read_by_an_app(not_read), "{not_read}");
        }
    }

    #[test]
    fn an_import_is_named_from_the_folder_of_the_file_that_has_it() {
        let text = "@b.md @../c.md @../../out.md @~/own.md @/etc/d.md";
        assert_eq!(imported_by("docs/a.md", text), ["docs/b.md", "c.md"]);
    }
}
