use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Component, Path};

use anyhow::Context;
use lane::ToolError;
use tempfile::TempDir;

use crate::change::local::{Entry, LINK, Local};
use crate::change::{AddedCommit, Check, Finding, HowChanged, short};

const LARGE: u64 = 1_000_000;
const LOOKED_AT_FOR_BINARY: usize = 8000;
const READ_AT_MOST: u64 = 16 << 20;
const MARKER_SIZE: usize = 7;
const MARKER_SIZE_ATTRIBUTE: &str = "conflict-marker-size";
const IGNORES: &str = ".gitignore";
const TAKEN_AS_IT_IS: &str = "./";
const MORE_THAN_ASKED: &str = "git gave more files than asked for";

struct Blob {
    size: u64,
    start: Vec<u8>,
}

impl Blob {
    fn is_binary(&self) -> bool {
        self.start
            .iter()
            .take(LOOKED_AT_FOR_BINARY)
            .any(|byte| *byte == 0)
    }

    fn is_whole(&self) -> bool {
        self.start.len() as u64 == self.size
    }

    fn is_the_same_but_for_white_space(&self, other: &Blob) -> bool {
        let words = |blob: &'_ Blob| -> Vec<u8> {
            let kept = blob.start.iter().filter(|byte| !byte.is_ascii_whitespace());
            kept.copied().collect()
        };
        self.is_whole() && other.is_whole() && words(self) == words(other)
    }

    fn marked_lines(&self, marker_size: usize) -> Vec<usize> {
        self.start
            .split(|byte| *byte == b'\n')
            .enumerate()
            .filter(|(_, line)| is_a_marker(line, marker_size))
            .map(|(at, _)| at + 1)
            .collect()
    }
}

fn is_a_marker(line: &[u8], size: usize) -> bool {
    line.first().is_some_and(|first| {
        b"<|>".contains(first)
            && line
                .get(..size)
                .is_some_and(|marker| marker.iter().all(|byte| byte == first))
            && line.get(size).is_none_or(u8::is_ascii_whitespace)
    })
}

fn megabytes(bytes: u64) -> String {
    let tenths = bytes / (LARGE / 10);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

fn leads_out(link: &str, target: &str) -> bool {
    if target.starts_with('/') {
        return true;
    }
    let mut depth = link.matches('/').count();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => match depth.checked_sub(1) {
                Some(above) => depth = above,
                None => return true,
            },
            _ => depth += 1,
        }
    }
    false
}

impl Local {
    fn marker_sizes(&self, changes: &[Entry]) -> anyhow::Result<BTreeMap<String, usize>> {
        let asked: String = changes
            .iter()
            .map(|entry| format!("{}\0", entry.path))
            .collect();
        let said = self.given(
            &["check-attr", "-z", "--stdin", MARKER_SIZE_ATTRIBUTE],
            &asked,
        )?;
        let said = String::from_utf8_lossy(&said);
        let fields: Vec<&str> = said.split('\0').collect();
        Ok(fields
            .as_chunks()
            .0
            .iter()
            .filter_map(|[path, _, size]| Some((path, size.parse().ok()?)))
            .filter(|(_, size)| *size > 0)
            .map(|(path, size)| ((*path).to_owned(), size))
            .collect())
    }

    fn each_blob(
        &self,
        objects: &[&str],
        mut each: impl FnMut(usize, Blob) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.git
            .each_blob::<anyhow::Error>(&self.root, &[], objects, |at, blob| {
                let mut start = Vec::new();
                blob.take(READ_AT_MOST).read_to_end(&mut start)?;
                let rest = std::io::copy(blob, &mut std::io::sink())?;
                let size = start.len() as u64 + rest;
                each(at, Blob { size, start })
            })
    }

    fn objects_the_base_lacks(&self) -> anyhow::Result<BTreeSet<String>> {
        let without_the_base = format!("^{}", self.base_commit);
        let without_its_files = format!("^{}^{{tree}}", self.base_commit);
        let listed = self.run(&[
            "rev-list",
            "--objects",
            "--no-object-names",
            &self.head,
            &without_the_base,
            &without_its_files,
        ])?;
        Ok(listed.lines().map(str::to_owned).collect())
    }

    fn sizes(&self, objects: &BTreeSet<&str>) -> anyhow::Result<BTreeMap<String, u64>> {
        let asked: String = objects.iter().map(|object| format!("{object}\n")).collect();
        let args = ["cat-file", "--batch-check=%(objectname) %(objectsize)"];
        let said = self.given(&args, &asked)?;
        Ok(String::from_utf8_lossy(&said)
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(object, size)| Some((object.to_owned(), size.parse().ok()?)))
            .collect())
    }
}

fn judged(entry: &Entry, new: &Blob, old: Option<&Blob>, marker: usize) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut finds = |check: Check, reason: String| {
        findings.push(Finding::of(check, entry.path.clone(), reason));
    };
    if new.is_binary() {
        finds(
            Check::Binary,
            format!("a binary file of {}", in_words(new.size)),
        );
    } else {
        let lines = new.marked_lines(marker);
        let before = old.map_or(0, |old| old.marked_lines(marker).len());
        if let Some(first) = lines.first().filter(|_| lines.len() > before) {
            finds(
                Check::ConflictMarkers,
                format!("holds conflict markers, the first in line {first}"),
            );
        }
    }
    let grew = new.size.saturating_sub(old.map_or(0, |old| old.size));
    if grew >= LARGE && !new.is_binary() {
        finds(
            Check::Large,
            match old {
                None => format!("a file of {}", megabytes(new.size)),
                Some(old) => format!(
                    "grew from {} to {}",
                    in_words(old.size),
                    megabytes(new.size)
                ),
            },
        );
    }
    if let Some(old) = old
        && !new.is_binary()
        && entry.old != entry.new
        && new.is_the_same_but_for_white_space(old)
    {
        let mode = entry
            .mode_change()
            .map(|modes| format!(" and in its mode, {modes}"));
        finds(
            Check::OnlyWhiteSpaceOrMode,
            format!("differs only in white space{}", mode.unwrap_or_default()),
        );
    }
    findings
}

fn in_words(bytes: u64) -> String {
    if bytes >= LARGE / 10 {
        megabytes(bytes)
    } else {
        format!("{bytes} bytes")
    }
}

fn kept_by_the_history(
    local: &Local,
    commits: &[AddedCommit],
    changes: &[Entry],
) -> anyhow::Result<Vec<Finding>> {
    let still_there: BTreeSet<&str> = changes.iter().map(|entry| &*entry.new).collect();
    let added = local.objects_the_base_lacks()?;
    let by_commit = local.by_commit(commits)?;
    let on_the_base: BTreeSet<(&str, &str)> = by_commit
        .iter()
        .map(|(_, entry)| entry)
        .chain(changes)
        .filter(|entry| entry.how != HowChanged::Added && !added.contains(&entry.old))
        .map(|entry| (&*entry.path, &*entry.old))
        .collect();
    let gone: Vec<&(String, Entry)> = by_commit
        .iter()
        .filter(|(_, entry)| {
            entry.holds_text_or_data()
                && added.contains(&entry.new)
                && !still_there.contains(&*entry.new)
        })
        .collect();
    let sizes = local.sizes(
        &gone
            .iter()
            .map(|(_, entry)| &*entry.new)
            .chain(on_the_base.iter().map(|(_, old)| *old))
            .collect(),
    )?;
    let size_of = |object: &str| sizes.get(object).copied().unwrap_or(0);
    let mut size_on_the_base: BTreeMap<&str, u64> = BTreeMap::new();
    for (path, old) in on_the_base {
        let largest = size_on_the_base.entry(path).or_default();
        *largest = size_of(old).max(*largest);
    }
    let mut largest: BTreeMap<&str, (u64, &str)> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (commit, entry) in gone {
        let before = size_on_the_base.get(&*entry.path).copied().unwrap_or(0);
        let size = size_of(&entry.new);
        let is_new = seen.insert(&*entry.new);
        if !is_new || size.saturating_sub(before) < LARGE {
            continue;
        }
        let kept = largest.entry(&entry.path).or_insert((size, commit));
        if kept.0 < size {
            *kept = (size, commit);
        }
    }
    Ok(largest
        .into_iter()
        .map(|(path, (size, commit))| {
            let reason = format!(
                "a file of {} in commit {}. A later commit took it out, but the history of the branch keeps it",
                megabytes(size),
                short(commit)
            );
            Finding::of(Check::Large, path.to_owned(), reason)
        })
        .collect())
}

pub fn by_content(
    local: &Local,
    commits: &[AddedCommit],
    changes: &[Entry],
) -> anyhow::Result<Vec<Finding>> {
    let marker_sizes = local.marker_sizes(changes)?;
    let mut findings = Vec::new();
    let mut objects = Vec::new();
    let mut read = Vec::new();
    for entry in changes {
        if entry.how == HowChanged::Changed
            && entry.old == entry.new
            && let Some(modes) = entry.mode_change()
        {
            findings.push(Finding::of(
                Check::OnlyWhiteSpaceOrMode,
                entry.path.clone(),
                format!("differs only in its mode, {modes}"),
            ));
        } else if entry.holds_text_or_data() || entry.is_a_link() {
            if entry.was_a_file() {
                objects.push(&*entry.old);
                read.push((entry, false));
            }
            objects.push(&*entry.new);
            read.push((entry, true));
        }
    }
    let mut old = None;
    local.each_blob(&objects, |at, blob| {
        let (entry, is_new) = read.get(at).context(MORE_THAN_ASKED)?;
        if !is_new {
            old = Some(blob);
            return Ok(());
        }
        let before = old.take();
        if entry.is_a_link() {
            let target = String::from_utf8_lossy(&blob.start);
            if leads_out(&entry.path, &target) {
                findings.push(Finding::of(
                    Check::LeadsOut,
                    entry.path.clone(),
                    format!("a link that leads out of the repository, to {target}"),
                ));
            }
            return Ok(());
        }
        let marker = marker_sizes.get(&entry.path).copied();
        findings.extend(judged(
            entry,
            &blob,
            before.as_ref(),
            marker.unwrap_or(MARKER_SIZE),
        ));
        Ok(())
    })?;
    findings.extend(kept_by_the_history(local, commits, changes)?);
    findings
        .sort_by(|one, next| (&one.check, &one.named.what).cmp(&(&next.check, &next.named.what)));
    Ok(findings)
}

pub fn ignored(local: &Local, changes: &[Entry]) -> anyhow::Result<Vec<Finding>> {
    let added: Vec<&Entry> = changes
        .iter()
        .filter(|entry| entry.how == HowChanged::Added)
        .collect();
    if added.is_empty() {
        return Ok(Vec::new());
    }
    let committed = committed_ignores(local)?;
    let tree = committed.path().display().to_string();
    let git_dir = local.run(&["rev-parse", "--path-format=absolute", "--git-dir"])?;
    let asked: String = added
        .iter()
        .map(|entry| format!("{TAKEN_AS_IT_IS}{}\0", entry.path))
        .collect();
    let args = [
        "--git-dir",
        &git_dir,
        "--work-tree",
        &tree,
        "check-ignore",
        "--no-index",
        "--verbose",
        "-z",
        "--stdin",
    ];
    let said = match local
        .git
        .bytes(committed.path(), &args, Some(asked.as_bytes()))
    {
        Ok(said) => said,
        Err(ToolError::Failed { stderr, .. }) if stderr.is_empty() => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let said = String::from_utf8_lossy(&said);
    let fields: Vec<&str> = said.split('\0').collect();
    Ok(fields
        .as_chunks()
        .0
        .iter()
        .filter(|[source, _, pattern, _]| {
            is_the_repositorys_own(Path::new(source)) && !pattern.starts_with('!')
        })
        .map(|[source, line, pattern, path]| {
            let path = path.strip_prefix(TAKEN_AS_IT_IS).unwrap_or(path);
            Finding::of(
                Check::Ignored,
                path.to_owned(),
                format!(
                    "added although the repository ignores it, by {pattern} in {source}:{line}"
                ),
            )
        })
        .collect())
}

fn is_the_repositorys_own(source: &Path) -> bool {
    source.is_relative()
        && source.file_name().is_some_and(|name| name == IGNORES)
        && source
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn committed_ignores(local: &Local) -> anyhow::Result<TempDir> {
    let listed = local
        .git
        .bytes(&local.root, &["ls-tree", "-r", "-z", &local.head], None)?;
    let listed = String::from_utf8_lossy(&listed);
    let (paths, objects): (Vec<&Path>, Vec<&str>) = listed
        .split('\0')
        .filter_map(|line| line.split_once('\t'))
        .filter(|(described, path)| {
            !described.starts_with(LINK) && is_the_repositorys_own(Path::new(path))
        })
        .filter_map(|(described, path)| Some((Path::new(path), described.rsplit(' ').next()?)))
        .unzip();
    let committed = tempfile::tempdir()?;
    local.each_blob(&objects, |at, blob| {
        let path = paths.get(at).context(MORE_THAN_ASKED)?;
        let path = committed.path().join(path);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        Ok(std::fs::write(path, blob.start)?)
    })?;
    Ok(committed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_followed_from_the_folder_it_lies_in() {
        for (link, target) in [
            ("a", "/etc/hosts"),
            ("a", "../b"),
            ("docs/a", "../../b"),
            ("docs/a", "x/../../../b"),
        ] {
            assert!(leads_out(link, target), "{link} {target}");
        }
        for (link, target) in [
            ("a", "b"),
            ("docs/a", "../b"),
            ("docs/deep/a", "./../../b"),
            ("docs/a", "x/../../b"),
        ] {
            assert!(!leads_out(link, target), "{link} {target}");
        }
    }

    #[test]
    fn a_marker_has_the_size_the_file_uses_and_an_underline_is_none() {
        for kind in ["<", "|", ">"] {
            assert!(is_a_marker(
                format!("{} HEAD", kind.repeat(7)).as_bytes(),
                7
            ));
            assert!(is_a_marker(kind.repeat(7).as_bytes(), 7));
            assert!(!is_a_marker(kind.repeat(8).as_bytes(), 7));
            assert!(is_a_marker(kind.repeat(10).as_bytes(), 10));
        }
        assert!(!is_a_marker(b"=======", 7));
        assert!(!is_a_marker(b"", 7));
    }
}
