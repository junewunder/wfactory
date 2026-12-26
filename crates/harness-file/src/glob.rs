use globset::GlobBuilder;

use crate::mistake::Found;
use crate::runs::items;
use crate::table::Entry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glob {
    pub pattern: String,
    pub key: String,
    pub line: usize,
}

pub(crate) fn read(entry: &Entry<'_>, found: &mut Found<'_>) -> Vec<Glob> {
    let write = format!(
        "write a list of paths from the top of the repository, such as {} = [\"src/**\", \"*.json\"]",
        entry.name
    );
    let Some(items) = items(entry, &write, found) else {
        return Vec::new();
    };
    if items.is_empty() {
        found.add(
            entry.at,
            &entry.path,
            "this names no path",
            format!("{write}, or take the key out"),
        );
    }
    let mut globs = Vec::new();
    for (at, pattern) in items {
        match GlobBuilder::new(&pattern).literal_separator(true).build() {
            Ok(_) => globs.push(Glob {
                pattern,
                key: entry.path.clone(),
                line: found.line_at(at),
            }),
            Err(error) => found.add(
                at,
                &entry.path,
                format!("{pattern:?} is no glob: {}", error.kind()),
                "write *, ? and [ab] within one name, ** for any folders, and {a,b} for either",
            ),
        }
    }
    globs
}
