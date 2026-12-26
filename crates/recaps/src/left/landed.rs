use std::collections::HashMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::reading::{Blob, FileLeft, fields, path_of, raw_blob};

const BEGINS_A_COMMIT: u8 = 1;

pub struct Landed {
    tips: Vec<HashMap<PathBuf, String>>,
    since: HashMap<PathBuf, Vec<(i64, Blob)>>,
}

impl Landed {
    pub fn in_branches(
        tree: &WorkTree,
        branches: &[&str],
        oldest: Option<Timestamp>,
    ) -> anyhow::Result<Landed> {
        let mut landed = Landed {
            tips: Vec::new(),
            since: HashMap::new(),
        };
        let Some(oldest) = oldest.filter(|_| !branches.is_empty()) else {
            return Ok(landed);
        };
        for branch in branches {
            let answer = tree.git(&["ls-tree", "-r", "-z", "--full-tree", branch], None, None)?;
            landed.tips.push(
                fields(&answer)
                    .filter_map(|line| {
                        let at = line.iter().position(|byte| *byte == b'\t')?;
                        let id = line[..at].rsplit(|byte| *byte == b' ').next()?;
                        let id = String::from_utf8_lossy(id).into_owned();
                        Some((path_of(&line[at + 1..]), id))
                    })
                    .collect(),
            );
        }
        let since = format!("--max-age={}", oldest.as_second().max(0));
        let mut asked = vec![
            "log",
            "--first-parent",
            "-m",
            "--root",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--format=%x01%ct",
            &since,
        ];
        asked.extend(branches);
        asked.push("--");
        let answer = tree.git(&asked, None, None)?;
        let mut second = 0;
        let mut rest = fields(&answer);
        while let Some(line) = rest.next() {
            if let Some(at) = line.strip_prefix(&[BEGINS_A_COMMIT]) {
                second = String::from_utf8_lossy(at).trim().parse().unwrap_or(0);
            } else if let Some((blob, path)) = raw_blob(line).zip(rest.next()) {
                let of_file = landed.since.entry(path_of(path)).or_default();
                of_file.push((second, blob));
            }
        }
        Ok(landed)
    }

    pub fn holds(&self, file: &FileLeft, at: Timestamp) -> bool {
        file.blob != Blob::NotRead
            && (self.is_at_a_tip(&file.path, &file.blob)
                || self.since.get(&file.path).is_some_and(|landed| {
                    landed
                        .iter()
                        .any(|(second, blob)| *second >= at.as_second() && *blob == file.blob)
                }))
    }

    fn is_at_a_tip(&self, path: &Path, blob: &Blob) -> bool {
        self.tips.iter().any(|tip| match (tip.get(path), blob) {
            (Some(there), Blob::Is(id)) => there == id,
            (None, Blob::Gone) => true,
            _ => false,
        })
    }
}
