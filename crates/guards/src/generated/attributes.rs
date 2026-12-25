use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use globset::GlobBuilder;

use crate::git::Git;

const FILE: &str = ".gitattributes";
const GENERATED: &str = "linguist-generated";
const VENDORED: &str = "linguist-vendored";
const DOES_NOT_GIVE_IT: [&[u8]; 3] = [b"unspecified", b"unset", b"false"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribute {
    Generated,
    Vendored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub attribute: Attribute,
    pub line: String,
}

pub fn mark_on(top: &Path, path: &Path) -> anyhow::Result<Option<Marked>> {
    if !top.join(".git").exists() {
        return Ok(None);
    }
    let mut asks = path.as_os_str().as_bytes().to_vec();
    asks.push(0);
    let answer = Git::new(top, &["check-attr", "-z", "--stdin", GENERATED, VENDORED])
        .told(&asks)?
        .bytes()?;
    let told: Vec<&[u8]> = answer.split(|byte| *byte == 0).collect();
    let is_given = |name: &str| {
        told.as_chunks::<3>()
            .0
            .iter()
            .any(|[_, said, value]| *said == name.as_bytes() && !DOES_NOT_GIVE_IT.contains(value))
    };
    let given = [
        (GENERATED, Attribute::Generated),
        (VENDORED, Attribute::Vendored),
    ]
    .into_iter()
    .find(|(name, _)| is_given(name));
    Ok(given.map(|(name, attribute)| Marked {
        attribute,
        line: line_that_gives(name, top, path)
            .unwrap_or_else(|| format!("the attribute {name}, which `git check-attr` shows")),
    }))
}

fn line_that_gives(name: &str, top: &Path, path: &Path) -> Option<String> {
    path.ancestors().skip(1).find_map(|folder| {
        let below = path.strip_prefix(folder).ok()?;
        let text = std::fs::read(top.join(folder).join(FILE)).ok()?;
        let text = String::from_utf8_lossy(&text);
        let (nth, line) = text
            .lines()
            .enumerate()
            .filter(|(_, line)| gives(line, name, below))
            .last()?;
        let file = folder.join(FILE);
        Some(format!(
            "`{}` in {}:{}",
            line.trim(),
            file.display(),
            nth + 1
        ))
    })
}

fn gives(line: &str, name: &str, path: &Path) -> bool {
    let line = line.trim();
    let quoted = line.strip_prefix('"').and_then(|rest| rest.split_once('"'));
    let Some((pattern, attributes)) = quoted.or_else(|| line.split_once([' ', '\t'])) else {
        return false;
    };
    let is_given = attributes
        .split_whitespace()
        .any(|word| word.split('=').next() == Some(name));
    is_given && !pattern.starts_with('#') && is_match(pattern, path)
}

fn is_match(pattern: &str, path: &Path) -> bool {
    let anchored = if pattern.contains('/') {
        pattern.trim_start_matches('/').to_owned()
    } else {
        format!("**/{pattern}")
    };
    GlobBuilder::new(&anchored)
        .literal_separator(true)
        .build()
        .is_ok_and(|glob| glob.compile_matcher().is_match(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_gives_the_attribute_to_the_paths_its_pattern_matches() {
        for (line, path, given) in [
            ("*.graphql.ts linguist-generated", "a/b.graphql.ts", true),
            ("*.ts linguist-generated=true", "b.ts", true),
            ("/a/*.ts text linguist-generated", "a/b.ts", true),
            ("a/** linguist-generated", "a/b/c.ts", true),
            ("\"a b/*\" linguist-generated", "a b/c.ts", true),
            ("a/*.ts linguist-generated", "a/b/c.ts", false),
            ("*.ts -linguist-generated", "b.ts", false),
            ("*.ts linguist-vendored", "b.ts", false),
            ("# *.ts linguist-generated", "b.ts", false),
        ] {
            assert_eq!(gives(line, GENERATED, Path::new(path)), given, "{line}");
        }
    }
}
