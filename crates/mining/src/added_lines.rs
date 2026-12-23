use serde::{Deserialize, Serialize};

pub const ADDED_LINES_FORMAT: [&str; 4] = [
    "--unified=0",
    "--inter-hunk-context=0",
    "--src-prefix=",
    "--dst-prefix=",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedLine {
    pub path: String,
    pub line: usize,
    pub text: String,
}

pub fn added_lines(patch: &str) -> Result<Vec<AddedLine>, String> {
    let mut added = Vec::new();
    let mut path = String::new();
    let mut lines = patch.split('\n');
    while let Some(line) = lines.next() {
        if let Some(named) = line.strip_prefix("+++ ") {
            path = named.trim_end_matches('\t').to_owned();
        }
        let Some(header) = line.strip_prefix("@@ ") else {
            continue;
        };
        let hunk =
            Hunk::read(header).ok_or_else(|| format!("cannot read git's hunk header {line:?}"))?;
        let mut number = hunk.first_added;
        for changed in lines.by_ref().take(hunk.removed) {
            if !changed.starts_with('-') {
                return Err(format!("git's hunk {line:?} holds {changed:?} too early"));
            }
        }
        while number < hunk.first_added + hunk.added {
            match lines.next() {
                Some(unended) if unended.starts_with('\\') => {}
                Some(changed) if changed.starts_with('+') => {
                    added.push(AddedLine {
                        path: path.clone(),
                        line: number,
                        text: changed[1..].to_owned(),
                    });
                    number += 1;
                }
                other => return Err(format!("git's hunk {line:?} ends early at {other:?}")),
            }
        }
    }
    Ok(added)
}

struct Hunk {
    removed: usize,
    first_added: usize,
    added: usize,
}

impl Hunk {
    fn read(header: &str) -> Option<Hunk> {
        let mut ranges = header.split(' ');
        let (_, removed) = range(ranges.next()?.strip_prefix('-')?)?;
        let (first_added, added) = range(ranges.next()?.strip_prefix('+')?)?;
        Some(Hunk {
            removed,
            first_added,
            added,
        })
    }
}

fn range(text: &str) -> Option<(usize, usize)> {
    match text.split_once(',') {
        Some((first, count)) => Some((first.parse().ok()?, count.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}
