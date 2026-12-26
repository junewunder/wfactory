use std::collections::{BTreeSet, HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::reading::{Blob, Commit, FileLeft, blobs_at, fields, fits_a_line, path_of, raw_blob};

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
        self.has(&file.path, &file.blob, at)
    }

    fn has(&self, path: &Path, blob: &Blob, at: Timestamp) -> bool {
        *blob != Blob::NotRead
            && (self.is_at_a_tip(path, blob)
                || self.since.get(path).is_some_and(|landed| {
                    landed
                        .iter()
                        .any(|(second, there)| *second >= at.as_second() && there == blob)
                }))
    }

    pub fn left_of_each(
        &self,
        here: &WorkTree,
        children_first: &[Commit],
    ) -> anyhow::Result<Vec<Vec<FileLeft>>> {
        let not_held: BTreeSet<&Path> = children_first
            .iter()
            .flat_map(|commit| commit.files.iter().map(move |file| (commit, file)))
            .filter(|(commit, file)| !self.holds(file, commit.at))
            .map(|(_, file)| file.path.as_path())
            .collect();
        let merged = self.held_in_merges(here, children_first, &not_held)?;
        let mut landed_later: HashMap<&str, HashSet<&Path>> = HashMap::new();
        let mut left = Vec::new();
        for commit in children_first {
            let mut later = landed_later.remove(commit.id.as_str()).unwrap_or_default();
            let (held, own): (Vec<&FileLeft>, Vec<&FileLeft>) = commit
                .files
                .iter()
                .partition(|file| self.holds(file, commit.at));
            left.push(
                own.into_iter()
                    .filter(|file| !later.contains(file.path.as_path()))
                    .cloned()
                    .collect(),
            );
            let held = held.iter().map(|file| file.path.as_path());
            later.extend(held.filter(|path| not_held.contains(path)));
            later.extend(merged.get(commit.id.as_str()).into_iter().flatten());
            for parent in &commit.parents {
                landed_later.entry(parent).or_default().extend(&later);
            }
        }
        Ok(left)
    }

    fn held_in_merges<'a>(
        &self,
        here: &WorkTree,
        commits: &'a [Commit],
        paths: &BTreeSet<&'a Path>,
    ) -> anyhow::Result<HashMap<&'a str, Vec<&'a Path>>> {
        let asked: Vec<(&Commit, &Path)> = commits
            .iter()
            .filter(|commit| commit.parents.len() > 1)
            .flat_map(|merge| paths.iter().map(move |path| (merge, *path)))
            .filter(|(_, path)| fits_a_line(path.as_os_str().as_bytes()))
            .collect();
        let places: Vec<(&str, &Path)> = asked
            .iter()
            .map(|(merge, path)| (merge.id.as_str(), *path))
            .collect();
        let mut held: HashMap<&str, Vec<&Path>> = HashMap::new();
        for ((merge, path), id) in asked.iter().zip(blobs_at(here, &places)?) {
            if self.has(path, &id.map_or(Blob::Gone, Blob::Is), merge.at) {
                held.entry(&merge.id).or_default().push(path);
            }
        }
        Ok(held)
    }

    fn is_at_a_tip(&self, path: &Path, blob: &Blob) -> bool {
        self.tips.iter().any(|tip| match (tip.get(path), blob) {
            (Some(there), Blob::Is(id)) => there == id,
            (None, Blob::Gone) => true,
            _ => false,
        })
    }
}
