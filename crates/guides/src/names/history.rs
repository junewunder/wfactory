use std::collections::{BTreeMap, BTreeSet};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Context;
use jiff::Timestamp;
use wf::first_look::WorkTree;

const MOVES_FOLLOWED: usize = 10;

pub struct History<'a> {
    tree: &'a WorkTree,
    has_a_commit: bool,
    pub is_whole: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gone {
    commit: Option<String>,
    pub was_a_file: bool,
}

impl Gone {
    fn when(&self) -> String {
        match &self.commit {
            Some(commit) => format!("in commit {commit}"),
            None => String::from("by a change not yet committed"),
        }
    }
}

impl<'a> History<'a> {
    pub fn of(tree: &'a WorkTree) -> anyhow::Result<History<'a>> {
        let shallow = tree.git(&["rev-parse", "--is-shallow-repository"], None, None)?;
        let head = tree.git(&["rev-parse", "--verify", "--quiet", "HEAD"], None, None);
        Ok(History {
            tree,
            has_a_commit: head.is_ok(),
            is_whole: shallow.trim_ascii() != b"true",
        })
    }

    pub fn has(&self, path: &str) -> bool {
        self.tree.folder().join(path).exists()
    }

    pub fn is_a_file(&self, path: &str) -> bool {
        self.tree.folder().join(path).is_file()
    }

    pub fn read(&self, file: &str) -> std::io::Result<Vec<u8>> {
        std::fs::read(self.tree.folder().join(file))
    }

    pub fn gone<'p>(
        &self,
        missing: impl IntoIterator<Item = &'p str>,
    ) -> anyhow::Result<BTreeMap<String, Gone>> {
        let missing: BTreeSet<&str> = missing.into_iter().collect();
        let mut gone = BTreeMap::new();
        if missing.is_empty() || !self.has_a_commit {
            return Ok(gone);
        }
        let deletions = ["--raw", "-z", "--no-renames", "--diff-filter=D"];
        let mut uncommitted = vec!["diff"];
        uncommitted.extend(deletions);
        uncommitted.push("HEAD");
        let mut committed = vec!["log", "-m", "--full-history", "--no-show-signature"];
        committed.extend(deletions);
        committed.extend(["--format=%h", "HEAD"]);
        let asked = [Some(uncommitted), self.is_whole.then_some(committed)];
        for mut args in asked.into_iter().flatten() {
            args.push("--");
            args.extend(&missing);
            let answer = self.answer(&args)?;
            let mut commit = None;
            let mut parts = answer.split('\0').map(str::trim_start);
            while let Some(part) = parts.next() {
                if part.starts_with(':') {
                    let deleted = parts.next().unwrap_or_default();
                    note(deleted, commit, &missing, &mut gone);
                } else if !part.is_empty() {
                    commit = Some(part);
                }
            }
        }
        let mut kept = BTreeMap::new();
        for (path, gone) in gone {
            let slash = if gone.was_a_file { "" } else { "/" };
            if !self.is_ignored_now(&format!("./{path}{slash}"))? {
                kept.insert(path, gone);
            }
        }
        Ok(kept)
    }

    fn is_ignored_now(&self, path: &str) -> anyhow::Result<bool> {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let asked = command
            .args(["check-ignore", "--quiet", "--"])
            .arg(path)
            .current_dir(self.tree.folder())
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("cannot run git in {}", self.tree.top))?;
        Ok(asked.status.success())
    }

    pub fn fate(&self, path: &str, gone: &Gone) -> anyhow::Result<String> {
        Ok(match self.now_at(path, gone)? {
            Some(new) => format!("it was moved to {new} {}: name that", gone.when()),
            None => format!(
                "it was removed {}: name what does its work now, or leave it out",
                gone.when()
            ),
        })
    }

    fn now_at(&self, path: &str, gone: &Gone) -> anyhow::Result<Option<String>> {
        let mut at = path.to_owned();
        let mut gone = gone.clone();
        for _ in 0..MOVES_FOLLOWED {
            let Some(new) = self.moved_to(&at, &gone)? else {
                return Ok(None);
            };
            if self.has(&new) {
                return Ok(Some(new));
            }
            let Some(later) = self.gone([new.as_str()])?.remove(&new) else {
                return Ok(None);
            };
            (at, gone) = (new, later);
        }
        Ok(None)
    }

    fn moved_to(&self, path: &str, gone: &Gone) -> anyhow::Result<Option<String>> {
        let renames = ["--name-status", "-z", "-M", "--diff-filter=R"];
        let mut args = match &gone.commit {
            Some(commit) => vec![
                "log",
                "-1",
                "-m",
                "--no-show-signature",
                "--format=",
                commit.as_str(),
            ],
            None => vec!["diff", "HEAD"],
        };
        args.extend(renames);
        let answer = self.answer(&args)?;
        let mut parts = answer
            .split('\0')
            .map(|part| part.trim_start_matches('\n'))
            .filter(|part| !part.is_empty());
        let mut places: BTreeMap<String, usize> = BTreeMap::new();
        while let (Some(_), Some(old), Some(new)) = (parts.next(), parts.next(), parts.next()) {
            let place = match old.strip_prefix(path) {
                Some("") => return Ok(Some(new.to_owned())),
                Some(below) if below.starts_with('/') => new.strip_suffix(below),
                _ => None,
            };
            if let Some(place) = place {
                *places.entry(place.to_owned()).or_default() += 1;
            }
        }
        let most = places.into_iter().max_by_key(|(_, files)| *files);
        Ok(most.map(|(place, _)| place))
    }

    pub fn added(&self, files: &BTreeSet<&Path>) -> anyhow::Result<BTreeMap<PathBuf, Timestamp>> {
        let mut added = BTreeMap::new();
        if files.is_empty() || !self.has_a_commit {
            return Ok(added);
        }
        let folders: BTreeSet<String> = files
            .iter()
            .filter_map(|file| Some(file.parent()?.to_string_lossy().into_owned()))
            .collect();
        let mut args = vec![
            "log",
            "--root",
            "--no-show-signature",
            "--raw",
            "-z",
            "-M",
            "--diff-filter=AR",
            "--format=%at",
            "HEAD",
            "--",
        ];
        args.extend(folders.iter().map(String::as_str));
        let answer = self.answer(&args)?;
        let mut known_as: BTreeMap<String, BTreeSet<&Path>> = files
            .iter()
            .map(|file| (file.to_string_lossy().into_owned(), BTreeSet::from([*file])))
            .collect();
        let mut at = None;
        let mut parts = answer.split('\0').map(str::trim_start);
        while let Some(part) = parts.next() {
            let Some(change) = part.strip_prefix(':') else {
                if let Ok(second) = part.parse() {
                    at = Some(Timestamp::from_second(second)?);
                }
                continue;
            };
            let file = parts.next().unwrap_or_default();
            let is_a_move = change
                .rsplit(' ')
                .next()
                .is_some_and(|how| how.starts_with('R'));
            if is_a_move {
                let now = parts.next().unwrap_or_default();
                let its = known_as.remove(now).unwrap_or_default();
                known_as.entry(file.to_owned()).or_default().extend(its);
            } else if let Some(at) = at {
                for its in known_as.get(file).into_iter().flatten() {
                    let first = added.entry(its.to_path_buf()).or_insert(at);
                    *first = at.min(*first);
                }
            }
        }
        Ok(added)
    }

    pub fn ever_had(&self, pattern: &str, folder: &str) -> anyhow::Result<bool> {
        if !self.has_a_commit {
            return Ok(false);
        }
        let answer = self.answer(&[
            "log",
            "-1",
            "--root",
            "--full-history",
            "--no-show-signature",
            "--no-renames",
            "--format=%H",
            &format!("-S{pattern}"),
            "--pickaxe-regex",
            "HEAD",
            "--",
            folder,
        ])?;
        Ok(!answer.is_empty())
    }

    pub fn every_text_of(
        &self,
        is_one: impl Fn(&str) -> bool,
    ) -> anyhow::Result<Vec<(String, String)>> {
        if !self.has_a_commit {
            return Ok(Vec::new());
        }
        let changes = self.tree.git(
            &[
                "log",
                "-m",
                "--root",
                "--full-history",
                "--no-show-signature",
                "--raw",
                "-z",
                "--no-renames",
                "--no-abbrev",
                "--format=",
                "HEAD",
            ],
            None,
            None,
        )?;
        let mut seen = BTreeSet::new();
        let mut versions: Vec<(&str, &str)> = Vec::new();
        let mut parts = changes
            .split(|byte| *byte == 0)
            .map(|part| std::str::from_utf8(part).unwrap_or_default());
        while let Some(part) = parts.next() {
            let Some(change) = part.trim_start().strip_prefix(':') else {
                continue;
            };
            let file = parts.next().unwrap_or_default();
            if !is_one(file) {
                continue;
            }
            let mut fields = change.split(' ').skip(2);
            let (before, after) = (fields.next(), fields.next());
            for blob in [after, before].into_iter().flatten() {
                if blob.contains(|digit| digit != '0') && seen.insert((file, blob)) {
                    versions.push((file, blob));
                }
            }
        }
        let texts = self.blobs(versions.iter().map(|(_, blob)| *blob))?;
        Ok(versions
            .iter()
            .filter_map(|(file, blob)| Some(((*file).to_owned(), texts.get(*blob)?.clone())))
            .collect())
    }

    fn blobs<'b>(
        &self,
        blobs: impl Iterator<Item = &'b str>,
    ) -> anyhow::Result<BTreeMap<String, String>> {
        let mut input = tempfile::tempfile().context("cannot make a file of blobs for git")?;
        let lines: String = blobs.map(|blob| format!("{blob}\n")).collect();
        input
            .write_all(lines.as_bytes())
            .and_then(|()| input.rewind())
            .context("cannot write the blobs for git")?;
        let answer = self.tree.git(&["cat-file", "--batch"], None, Some(input))?;
        let mut texts = BTreeMap::new();
        let mut rest = answer.as_slice();
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            let head = String::from_utf8_lossy(&rest[..end]);
            rest = &rest[end + 1..];
            let [blob, _, size] = head.split(' ').collect::<Vec<_>>()[..] else {
                continue;
            };
            let size: usize = size
                .parse()
                .with_context(|| format!("cannot read git's line about a blob {head:?}"))?;
            let text = rest
                .get(..size)
                .with_context(|| format!("git gave less of the blob {blob} than it said"))?;
            texts.insert(blob.to_owned(), String::from_utf8_lossy(text).into_owned());
            rest = rest.get(size + 1..).unwrap_or_default();
        }
        Ok(texts)
    }

    fn answer(&self, args: &[&str]) -> anyhow::Result<String> {
        let answer = self.tree.git(args, None, None)?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }
}

fn note(
    deleted: &str,
    commit: Option<&str>,
    missing: &BTreeSet<&str>,
    gone: &mut BTreeMap<String, Gone>,
) {
    let mut at = Some(deleted);
    while let Some(path) = at {
        if missing.contains(path) {
            gone.entry(path.to_owned()).or_insert_with(|| Gone {
                commit: commit.map(str::to_owned),
                was_a_file: path == deleted,
            });
        }
        at = path.rsplit_once('/').map(|(folder, _)| folder);
    }
}
