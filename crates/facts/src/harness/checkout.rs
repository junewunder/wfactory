use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;

use anyhow::Context;
use jiff::Timestamp;
use wf::first_look::WorkTree;

use super::parts::Parts;
use super::pieces::{Blob, Files, Pieces, Reading, Texts};

const LINK: &str = "120000";
const NEW_MODE_FIELD: usize = 1;
const NEW_BLOB_FIELD: usize = 3;

pub struct Checkout {
    tree: Option<WorkTree>,
    parts: Parts,
    trees: HashMap<String, String>,
    made: RefCell<HashMap<String, Rc<At>>>,
    texts: RefCell<HashMap<String, String>>,
}

pub(super) struct At {
    pub files: Files,
    pub pieces: Pieces,
}

pub(super) struct Landed {
    pub commit: String,
    pub at: Timestamp,
    changed: BTreeMap<String, Option<Blob>>,
}

pub(super) struct Line {
    pub starts_with: Pieces,
    pub states: Vec<(Landed, Pieces)>,
    pub cut_short: bool,
}

impl Texts for Checkout {
    fn text(&self, blob: &str) -> anyhow::Result<String> {
        if let Some(known) = self.texts.borrow().get(blob) {
            return Ok(known.clone());
        }
        let text = self.git(&["cat-file", "blob", blob])?;
        self.texts
            .borrow_mut()
            .insert(blob.to_owned(), text.clone());
        Ok(text)
    }
}

fn blob(mode: &str, id: &str) -> Blob {
    Blob {
        id: id.to_owned(),
        is_a_link: mode == LINK,
    }
}

fn unread(line: &str) -> String {
    format!("cannot read git's line {line:?}")
}

fn landed_in(log: &str) -> anyhow::Result<Vec<Landed>> {
    let mut landed: Vec<Landed> = Vec::new();
    let mut parts = log.split('\0');
    while let Some(line) = parts.next().map(str::trim_start) {
        if line.is_empty() {
            continue;
        }
        let Some(change) = line.strip_prefix(':') else {
            let (commit, second) = line.split_once(' ').with_context(|| unread(line))?;
            landed.push(Landed {
                commit: commit.to_owned(),
                at: Timestamp::from_second(second.trim().parse()?)?,
                changed: BTreeMap::new(),
            });
            continue;
        };
        let fields: Vec<&str> = change.split(' ').collect();
        let ((mode, id), path) = fields
            .get(NEW_MODE_FIELD)
            .zip(fields.get(NEW_BLOB_FIELD))
            .zip(parts.next())
            .with_context(|| unread(line))?;
        let is_gone = id.bytes().all(|digit| digit == b'0');
        landed
            .last_mut()
            .with_context(|| unread(line))?
            .changed
            .insert(path.to_owned(), (!is_gone).then(|| blob(mode, id)));
    }
    Ok(landed)
}

impl Checkout {
    pub fn of<'a>(
        root: &Path,
        parts: Parts,
        commits: impl IntoIterator<Item = &'a str>,
    ) -> anyhow::Result<Checkout> {
        let mut checkout = Checkout {
            tree: WorkTree::around(root),
            parts,
            trees: HashMap::new(),
            made: RefCell::default(),
            texts: RefCell::default(),
        };
        let is_an_id = |commit: &&str| commit.bytes().all(|digit| digit.is_ascii_hexdigit());
        let commits: Vec<&str> = commits.into_iter().filter(is_an_id).collect();
        if checkout.tree.is_some() && !commits.is_empty() {
            let mut asked = vec![
                "log",
                "--no-walk=unsorted",
                "--ignore-missing",
                "--format=%H %T",
            ];
            asked.extend(commits);
            checkout.trees = checkout
                .git(&asked)?
                .lines()
                .filter_map(|line| line.split_once(' '))
                .map(|(commit, tree)| (commit.to_owned(), tree.to_owned()))
                .collect();
        }
        Ok(checkout)
    }

    fn git(&self, args: &[&str]) -> anyhow::Result<String> {
        let tree = self.tree.as_ref().context(
            "this factory runs in no git checkout, so nothing says what its harness was",
        )?;
        let answer = tree.git(args, None, None)?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }

    pub(super) fn reading(&self) -> Reading<'_, Checkout> {
        Reading {
            parts: &self.parts,
            texts: self,
        }
    }

    fn files_at(&self, tree: &str) -> anyhow::Result<Files> {
        self.git(&["ls-tree", "-r", "-z", "--full-tree", tree])?
            .split('\0')
            .filter(|line| !line.is_empty())
            .map(|line| {
                let (about, path) = line.split_once('\t').with_context(|| unread(line))?;
                let mut about = about.split(' ');
                let (mode, id) = about
                    .next()
                    .zip(about.nth(1))
                    .with_context(|| unread(line))?;
                Ok((path.to_owned(), blob(mode, id)))
            })
            .collect()
    }

    pub(super) fn at(&self, commit: &str) -> anyhow::Result<Option<Rc<At>>> {
        let Some(tree) = self.trees.get(commit) else {
            return Ok(None);
        };
        if let Some(known) = self.made.borrow().get(tree) {
            return Ok(Some(Rc::clone(known)));
        }
        let files = self.files_at(tree)?;
        let pieces = self.reading().pieces(&files)?;
        let at = Rc::new(At { files, pieces });
        self.made.borrow_mut().insert(tree.clone(), Rc::clone(&at));
        Ok(Some(at))
    }

    fn may_change_a_piece(&self, landed: &Landed, pieces: &Pieces) -> bool {
        landed.changed.keys().any(|path| {
            self.parts.of(path).is_some()
                || pieces.values().any(|piece| piece.made_of.contains(path))
        })
    }

    pub fn has(&self, reference: &str) -> anyhow::Result<bool> {
        let found = self.git(&["for-each-ref", "--format=%(refname)", reference])?;
        Ok(found.lines().any(|name| name == reference))
    }

    pub(super) fn line(&self, tip: &str, since: Timestamp) -> anyhow::Result<Line> {
        let commits = self.git(&["log", "--first-parent", "--format=%H %ct", tip, "--"])?;
        let commits: Vec<(&str, i64)> = commits
            .lines()
            .map(|line| {
                let (commit, second) = line.split_once(' ').with_context(|| unread(line))?;
                Ok((commit, second.parse()?))
            })
            .collect::<anyhow::Result<_>>()?;
        let within = commits
            .iter()
            .take_while(|(_, second)| *second >= since.as_second())
            .count();
        let mut files = match commits.get(within) {
            Some((before, _)) => self.files_at(before)?,
            None => Files::new(),
        };
        let mut pieces = self.reading().pieces(&files)?;
        let mut line = Line {
            starts_with: pieces.clone(),
            states: Vec::new(),
            cut_short: within == commits.len()
                && self.git(&["rev-parse", "--is-shallow-repository"])?.trim() == "true",
        };
        if within == 0 {
            return Ok(line);
        }
        let log = self.git(&[
            "-c",
            "log.showRoot=true",
            "log",
            "--first-parent",
            "--diff-merges=first-parent",
            "--raw",
            "--no-renames",
            "--no-abbrev",
            "-z",
            "--format=%H %ct",
            &format!("--max-count={within}"),
            tip,
            "--",
        ])?;
        for landed in landed_in(&log)?.into_iter().rev() {
            for (path, blob) in &landed.changed {
                match blob {
                    Some(blob) => files.insert(path.clone(), blob.clone()),
                    None => files.remove(path),
                };
            }
            if self.may_change_a_piece(&landed, &pieces) {
                let now = self.reading().pieces(&files)?;
                if now != pieces {
                    pieces.clone_from(&now);
                    line.states.push((landed, now));
                }
            }
        }
        Ok(line)
    }
}
