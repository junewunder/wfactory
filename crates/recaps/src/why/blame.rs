use std::collections::BTreeSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use wf::LinesNamed;
use wf::first_look::WorkTree;

use crate::left::reading::{commit_at, fields, path_of};

const COMMITS_TO_IGNORE: &str = ".git-blame-ignore-revs";
const NAMES_MORE_OF_THEM: &str = "blame.ignoreRevsFile";
const BEGINS_A_COMMENT: char = '#';
const FILE_THEN: &[u8] = b"filename ";
const CONTENT: u8 = b'\t';
const QUOTED: &[u8] = b"\"";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub commit: Option<String>,
    pub file: PathBuf,
}

pub struct Part {
    pub from: Source,
    pub lines: Vec<usize>,
}

pub struct ToIgnore {
    file: Option<&'static str>,
    commits: BTreeSet<String>,
}

impl ToIgnore {
    pub fn of(tree: &WorkTree) -> ToIgnore {
        let own = tree.folder().join(COMMITS_TO_IGNORE);
        let file = own.is_file().then_some(COMMITS_TO_IGNORE);
        let asked = [
            "config",
            "--type=path",
            "--null",
            "--get-all",
            NAMES_MORE_OF_THEM,
        ];
        let more = tree.git(&asked, None, None).unwrap_or_default();
        let more = fields(&more).map(|path| tree.folder().join(path_of(path)));
        let commits = std::iter::once(own)
            .chain(more)
            .filter_map(|list| std::fs::read_to_string(list).ok())
            .flat_map(|list| list.lines().filter_map(commit_on).collect::<Vec<_>>())
            .collect();
        ToIgnore { file, commits }
    }

    pub fn names(&self, commit: &str) -> bool {
        self.commits.contains(commit)
    }
}

fn commit_on(line: &str) -> Option<String> {
    let commit = line.split(BEGINS_A_COMMENT).next()?.trim();
    (!commit.is_empty()).then(|| commit.to_ascii_lowercase())
}

fn is_no_commit(id: &str) -> bool {
    id.bytes().all(|digit| digit == b'0')
}

pub fn blame(
    tree: &WorkTree,
    path: &Path,
    lines: &LinesNamed,
    to_ignore: &ToIgnore,
) -> anyhow::Result<Vec<Part>> {
    let is_tracked = !tree.git(&["ls-files", "-z"], Some(path), None)?.is_empty();
    if !is_tracked || commit_at(tree, "HEAD").is_none() {
        return in_no_commit(tree, path, lines).map(|part| vec![part]);
    }
    let range = format!("-L{},{}", lines.first, lines.last);
    let mut asked = vec!["blame", "--line-porcelain", "-w", &range];
    if let Some(file) = to_ignore.file {
        asked.extend(["--ignore-revs-file", file]);
    }
    let answer = tree.git(&asked, Some(path), None)?;
    parts_in(&answer, path)
}

fn in_no_commit(tree: &WorkTree, path: &Path, lines: &LinesNamed) -> anyhow::Result<Part> {
    let file = tree.folder().join(path);
    let content =
        std::fs::read(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let there = content.split_inclusive(|byte| *byte == b'\n').count();
    anyhow::ensure!(
        lines.first <= there,
        "{} has only {there} lines",
        path.display()
    );
    Ok(Part {
        from: Source {
            commit: None,
            file: path.to_path_buf(),
        },
        lines: (lines.first..=lines.last.min(there)).collect(),
    })
}

fn parts_in(answer: &[u8], path: &Path) -> anyhow::Result<Vec<Part>> {
    let mut parts: Vec<Part> = Vec::new();
    let mut head: Option<(String, usize)> = None;
    let mut file = path.to_path_buf();
    for line in answer.split(|byte| *byte == b'\n') {
        let Some((commit, number)) = &head else {
            if !line.is_empty() {
                head = Some(head_in(line)?);
                file = path.to_path_buf();
            }
            continue;
        };
        if let Some(name) = line.strip_prefix(FILE_THEN) {
            if !name.starts_with(QUOTED) {
                file = path_of(name);
            }
        } else if line.first() == Some(&CONTENT) {
            let from = Source {
                commit: (!is_no_commit(commit)).then(|| commit.clone()),
                file: file.clone(),
            };
            match parts.iter_mut().find(|part| part.from == from) {
                Some(part) => part.lines.push(*number),
                None => parts.push(Part {
                    from,
                    lines: vec![*number],
                }),
            }
            head = None;
        }
    }
    Ok(parts)
}

fn head_in(line: &[u8]) -> anyhow::Result<(String, usize)> {
    let line = String::from_utf8_lossy(line);
    let mut words = line.split(' ');
    words
        .next()
        .zip(words.nth(1).and_then(|number| number.parse().ok()))
        .map(|(commit, number)| (commit.to_owned(), number))
        .with_context(|| format!("cannot read git's line about who wrote a line {line:?}"))
}

pub fn is_in(names: &[String], path: &Path) -> bool {
    let path = String::from_utf8_lossy(path.as_os_str().as_bytes());
    names.iter().any(|name| *name == path)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::parts_in;

    #[test]
    fn lines_of_one_commit_are_told_together_with_the_name_the_file_had_then() {
        let old = "a".repeat(40);
        let none = "0".repeat(40);
        let answer = format!(
            "{old} 4 1 1\nauthor a\nfilename old name\n\t{none} 1 1\n{none} 2 2 1\nfilename new\n\tx\n{old} 5 3 1\nfilename old name\n\t\n"
        );
        let parts = parts_in(answer.as_bytes(), Path::new("new")).unwrap();
        let [first, second] = parts.as_slice() else {
            panic!("{} parts", parts.len());
        };
        assert_eq!(first.from.commit.as_ref(), Some(&old));
        assert_eq!(first.from.file, Path::new("old name"));
        assert_eq!(first.lines, [1, 3]);
        assert_eq!(second.from.commit, None);
        assert_eq!(second.lines, [2]);
    }
}
