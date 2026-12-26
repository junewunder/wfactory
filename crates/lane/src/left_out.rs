mod functions;
mod in_reviews;
mod in_words;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::git::{Git, ToolError, failed};
use crate::pull_request::unmerged;
use crate::resolver::{MARKER_SIZE, RESOLVE_STEP, Resolver, holds_markers};

pub use in_reviews::LEFT_OUT_OF_MERGES;

pub const BY_A_RESOLVER: &str = "by one of the factory's resolvers";

const REGULAR_MODES: [&str; 2] = ["100644", "100755"];
const NO_COMMON_ANCESTOR: i32 = 1;
const CONFLICTED: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum LeftOutUnread {
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error("{commit} has {parents} parents, and only a merge of two commits is read: name one")]
    NotAMerge { commit: String, parents: usize },
    #[error("still unmerged: {}. Settle each one and stage it with git add first", files.join(", "))]
    StillUnmerged { files: Vec<String> },
    #[error("cannot copy the index {}: {source}", path.display())]
    Index {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeSide {
    MergedInto,
    MergedIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AddedBy {
    pub commit: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LineLeftOut {
    pub line: usize,
    pub text: String,
    pub added_by: AddedBy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FunctionLeftOut {
    pub file: String,
    pub side: MergeSide,
    pub name: String,
    pub is_test: bool,
    pub first_line: usize,
    pub last_line: usize,
    pub lines: Vec<LineLeftOut>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinesLeftOut {
    pub file: String,
    pub side: MergeSide,
    pub lines: Vec<LineLeftOut>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SettledBefore {
    pub files: BTreeSet<String>,
    pub how: String,
    pub others_unknown: Option<String>,
}

impl SettledBefore {
    pub fn by_a_resolver(files: BTreeSet<String>) -> SettledBefore {
        SettledBefore {
            files,
            how: String::from(BY_A_RESOLVER),
            others_unknown: None,
        }
    }

    pub fn unknown(why: String) -> SettledBefore {
        SettledBefore {
            others_unknown: Some(why),
            ..SettledBefore::by_a_resolver(BTreeSet::new())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub merge: String,
    pub merged_into: String,
    pub merged_in: String,
    pub functions: Vec<FunctionLeftOut>,
    pub lines: Vec<LinesLeftOut>,
    pub unlisted_without_a_conflict: bool,
    pub not_read: SettledBefore,
}

impl LeftOut {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.lines.is_empty() && self.not_read.files.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct MergeToRead {
    top: PathBuf,
    name: String,
    sides: [String; 2],
    result: String,
}

struct Changed {
    path: String,
    old: Option<String>,
    new: Option<String>,
}

struct BlamedLine {
    added_by: AddedBy,
    was_there_before: bool,
    text: String,
}

const GIT: Git<'static> = Git::limited_to(crate::DEFAULT_GIT_LIMIT);

pub fn settled_by_resolvers(
    conn: &Connection,
    [merged_into, merged_in]: [&str; 2],
) -> Result<SettledBefore, Error> {
    #[derive(Deserialize)]
    struct Conflicted {
        #[serde(default)]
        conflicted: BTreeSet<String>,
    }
    let steps: Vec<(String, String)> = conn
        .prepare(
            "SELECT input, result FROM effect
             WHERE kind = ?1 AND result IS NOT NULL
               AND json_extract(input, '$.head') = ?2
               AND json_extract(input, '$.base') = ?3
             ORDER BY id",
        )?
        .query_map(params![RESOLVE_STEP, merged_into, merged_in], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<_, _>>()?;
    let mut files = BTreeSet::new();
    for (input, result) in steps {
        let handed: Conflicted = serde_json::from_str(&input)?;
        let left: Conflicted = serde_json::from_str(&result)?;
        files.extend(handed.conflicted.difference(&left.conflicted).cloned());
    }
    Ok(SettledBefore::by_a_resolver(files))
}

impl MergeToRead {
    pub fn at(dir: &Path, revision: &str) -> Result<MergeToRead, LeftOutUnread> {
        let top = top_of(dir)?;
        let named = format!("{revision}^{{commit}}");
        let commit = GIT.run(&top, &["rev-parse", "--verify", "--end-of-options", &named])?;
        let listed = GIT.run(&top, &["rev-list", "--parents", "-n", "1", &commit])?;
        let parents: Vec<&str> = listed.split(' ').skip(1).collect();
        let [merged_into, merged_in] = parents[..] else {
            return Err(LeftOutUnread::NotAMerge {
                commit,
                parents: parents.len(),
            });
        };
        Ok(MergeToRead {
            sides: [merged_into.to_owned(), merged_in.to_owned()],
            top,
            name: commit.clone(),
            result: commit,
        })
    }

    pub fn under_way(dir: &Path) -> Result<Option<MergeToRead>, LeftOutUnread> {
        let top = top_of(dir)?;
        let asks = ["rev-parse", "--verify", "--quiet", "MERGE_HEAD"];
        let merged_in = GIT.ran(&top, &asks)?;
        if merged_in.code != Some(0) {
            return Ok(None);
        }
        let mut files = Vec::new();
        for file in unmerged(&GIT, &top)? {
            if std::fs::read(top.join(&file)).is_ok_and(|text| holds_markers(&text, MARKER_SIZE)) {
                files.push(file);
            }
        }
        if !files.is_empty() {
            return Err(LeftOutUnread::StillUnmerged { files });
        }
        let result = tree_as_it_stands(&top)?;
        let sides = [GIT.head(&top)?, merged_in.stdout.trim().to_owned()];
        Ok(Some(MergeToRead::made(top, sides, result)))
    }

    pub fn staged(dir: &Path, tree: &str) -> Result<MergeToRead, LeftOutUnread> {
        let top = top_of(dir)?;
        let sides = [
            GIT.head(&top)?,
            GIT.run(&top, &["rev-parse", "--verify", "MERGE_HEAD"])?,
        ];
        Ok(MergeToRead::made(top, sides, tree.trim().to_owned()))
    }

    fn made(top: PathBuf, sides: [String; 2], result: String) -> MergeToRead {
        MergeToRead {
            top,
            name: String::from("under way"),
            sides,
            result,
        }
    }

    pub fn sides(&self) -> [&str; 2] {
        self.sides.each_ref().map(String::as_str)
    }

    pub fn conflicted(&self) -> Result<Option<BTreeSet<String>>, LeftOutUnread> {
        let [merged_into, merged_in] = self.sides();
        let args = [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "--allow-unrelated-histories",
            "-z",
            merged_into,
            merged_in,
        ];
        let ran = GIT.ran(&self.top, &args)?;
        match ran.code {
            Some(0) => Ok(None),
            Some(CONFLICTED) => Ok(Some(
                ran.stdout
                    .split_terminator('\0')
                    .skip(1)
                    .map(str::to_owned)
                    .collect(),
            )),
            _ => Err(failed(&self.top, &args, &ran).into()),
        }
    }

    pub fn left_out(
        &self,
        restored_by: Option<&str>,
        resolvers: &[Resolver],
        settled: SettledBefore,
    ) -> Result<LeftOut, LeftOutUnread> {
        let mut found = LeftOut {
            merge: self.name.clone(),
            merged_into: self.sides[0].clone(),
            merged_in: self.sides[1].clone(),
            functions: Vec::new(),
            lines: Vec::new(),
            unlisted_without_a_conflict: false,
            not_read: settled,
        };
        let bases = self.common_ancestors()?;
        let missing = self.missing(&bases, restored_by)?;
        let mut to_blame = Vec::new();
        for (side, commit, missing) in [
            (MergeSide::MergedInto, &self.sides[0], &missing[0]),
            (MergeSide::MergedIn, &self.sides[1], &missing[1]),
        ] {
            for changed in self.files_with(&bases[0], commit, missing)? {
                to_blame.push((side, commit, missing, changed));
            }
        }
        to_blame.retain(|(.., changed)| !found.not_read.files.contains(&changed.path));
        if to_blame.is_empty() {
            return Ok(found);
        }
        if found.not_read.files.is_empty() && self.conflicted()?.is_none() {
            found.unlisted_without_a_conflict = true;
            return Ok(found);
        }
        for (side, commit, missing, changed) in to_blame {
            if resolvers.iter().any(|by| by.writes(&changed.path)) {
                found.not_read.files.insert(changed.path);
                continue;
            }
            let blamed = self.blamed(commit, &bases, &changed.path)?;
            let before = match &changed.old {
                Some(object) => self.text(object)?,
                None => String::new(),
            };
            found.sort_in(side, changed.path, &blamed, missing, &before);
        }
        found
            .functions
            .sort_by_key(|function| (!function.is_test, function.file.clone()));
        Ok(found)
    }

    fn common_ancestors(&self) -> Result<Vec<String>, LeftOutUnread> {
        let [merged_into, merged_in] = self.sides();
        let args = ["merge-base", "--all", merged_into, merged_in];
        let ran = GIT.ran(&self.top, &args)?;
        match ran.code {
            Some(0) => Ok(ran.stdout.lines().map(str::to_owned).collect()),
            Some(NO_COMMON_ANCESTOR) => {
                let empty = ["hash-object", "-t", "tree", "--stdin"];
                Ok(vec![GIT.run(&self.top, &empty)?])
            }
            _ => Err(failed(&self.top, &args, &ran).into()),
        }
    }

    fn missing(
        &self,
        bases: &[String],
        restored_by: Option<&str>,
    ) -> Result<[HashSet<String>; 2], LeftOutUnread> {
        let mut missing = [
            self.added(bases, &self.sides[0])?,
            self.added(bases, &self.sides[1])?,
        ];
        let changed = |from: &str, to: &str| -> Result<Vec<String>, LeftOutUnread> {
            let changes = self.changes(from, to)?.into_iter();
            Ok(changes.filter_map(|changed| changed.new).collect())
        };
        self.drop_those_in(&changed(&bases[0], &self.result)?, &mut missing)?;
        if let Some(later) = restored_by {
            self.drop_those_in(&changed(&self.result, later)?, &mut missing)?;
        }
        if missing.iter().any(|missing| !missing.is_empty()) {
            self.drop_those_in(&self.every_file()?, &mut missing)?;
        }
        Ok(missing)
    }

    fn added(&self, bases: &[String], side: &str) -> Result<HashSet<String>, LeftOutUnread> {
        let mut added: Option<HashSet<String>> = None;
        for base in bases {
            let mut objects = Vec::new();
            let mut counts_as = Vec::new();
            for changed in self.changes(base, side)? {
                for (object, count) in [(changed.old, -1), (changed.new, 1)] {
                    if let Some(object) = object {
                        objects.push(object);
                        counts_as.push(count);
                    }
                }
            }
            let mut counts: HashMap<String, i64> = HashMap::new();
            self.each_text(&objects, |at, text| {
                for line in text.lines().filter_map(without_white_space) {
                    *counts.entry(line).or_default() += counts_as[at];
                }
            })?;
            counts.retain(|_, count| *count > 0);
            added = Some(match added {
                None => counts.into_keys().collect(),
                Some(mut added) => {
                    added.retain(|line| counts.contains_key(line));
                    added
                }
            });
        }
        Ok(added.unwrap_or_default())
    }

    fn drop_those_in(
        &self,
        objects: &[String],
        missing: &mut [HashSet<String>; 2],
    ) -> Result<(), LeftOutUnread> {
        self.each_text(objects, |_, text| {
            for line in text.lines().filter_map(without_white_space) {
                for missing in missing.iter_mut() {
                    missing.remove(&line);
                }
            }
        })
    }

    fn files_with(
        &self,
        base: &str,
        side: &str,
        lines: &HashSet<String>,
    ) -> Result<Vec<Changed>, LeftOutUnread> {
        if lines.is_empty() {
            return Ok(Vec::new());
        }
        let mut changes = self.changes(base, side)?;
        changes.retain(|changed| changed.new.is_some());
        let objects: Vec<String> = changes.iter().filter_map(|one| one.new.clone()).collect();
        let mut holds = vec![false; objects.len()];
        self.each_text(&objects, |at, text| {
            holds[at] = text
                .lines()
                .filter_map(without_white_space)
                .any(|line| lines.contains(&line));
        })?;
        let mut holds = holds.into_iter();
        changes.retain(|_| holds.next().unwrap_or_default());
        Ok(changes)
    }

    fn changes(&self, from: &str, to: &str) -> Result<Vec<Changed>, LeftOutUnread> {
        let args = [
            "diff-tree",
            "-r",
            "-z",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            from,
            to,
        ];
        let listed = GIT.run(&self.top, &args)?;
        let mut fields = listed.split_terminator('\0');
        let mut changes = Vec::new();
        while let (Some(described), Some(path)) = (fields.next(), fields.next()) {
            let described = described.trim_start_matches(':');
            let [old_mode, new_mode, old, new, _] = described.split(' ').collect::<Vec<_>>()[..]
            else {
                continue;
            };
            let regular =
                |mode, object: &str| REGULAR_MODES.contains(&mode).then(|| object.to_owned());
            changes.push(Changed {
                path: path.to_owned(),
                old: regular(old_mode, old),
                new: regular(new_mode, new),
            });
        }
        Ok(changes)
    }

    fn every_file(&self) -> Result<Vec<String>, LeftOutUnread> {
        let listed = GIT.run(
            &self.top,
            &["ls-tree", "-r", "-z", "--full-tree", &self.result],
        )?;
        Ok(listed
            .split_terminator('\0')
            .filter_map(|entry| {
                let described = entry.split('\t').next()?;
                match described.split(' ').collect::<Vec<_>>()[..] {
                    [mode, _, object] if REGULAR_MODES.contains(&mode) => Some(object.to_owned()),
                    _ => None,
                }
            })
            .collect())
    }

    fn each_text(
        &self,
        objects: &[String],
        mut each: impl FnMut(usize, &str),
    ) -> Result<(), LeftOutUnread> {
        if objects.is_empty() {
            return Ok(());
        }
        let named: Vec<&str> = objects.iter().map(String::as_str).collect();
        GIT.each_blob::<ToolError>(&self.top, &[], &named, |at, blob| {
            let mut content = Vec::new();
            blob.read_to_end(&mut content)
                .map_err(|source| ToolError::Spawn {
                    program: String::from("git"),
                    args: format!("cat-file --batch, for {}", named[at]),
                    dir: self.top.clone(),
                    source,
                })?;
            if !content.contains(&0) {
                each(at, &String::from_utf8_lossy(&content));
            }
            Ok(())
        })?;
        Ok(())
    }

    fn text(&self, object: &str) -> Result<String, LeftOutUnread> {
        let mut found = String::new();
        self.each_text(&[object.to_owned()], |_, text| found = text.to_owned())?;
        Ok(found)
    }

    fn blamed(
        &self,
        side: &str,
        bases: &[String],
        path: &str,
    ) -> Result<Vec<BlamedLine>, LeftOutUnread> {
        let mut args = vec![
            "-c",
            "blame.ignoreRevsFile=",
            "blame",
            "--line-porcelain",
            "--root",
            "-w",
            side,
        ];
        let share_history = GIT.ran(
            &self.top,
            &["cat-file", "-e", &format!("{}^{{commit}}", bases[0])],
        )?;
        let before: Vec<String> = bases.iter().map(|base| format!("^{base}")).collect();
        if share_history.code == Some(0) {
            args.extend(before.iter().map(String::as_str));
        }
        args.extend(["--", path]);
        let answer = GIT.bytes(&self.top, &args, None)?;
        Ok(blamed_lines(&String::from_utf8_lossy(&answer)))
    }
}

fn blamed_lines(porcelain: &str) -> Vec<BlamedLine> {
    let mut lines = Vec::new();
    let mut commit = None;
    let mut subject = "";
    let mut was_there_before = false;
    for line in porcelain.split_terminator('\n') {
        if let Some(text) = line.strip_prefix('\t') {
            lines.push(BlamedLine {
                added_by: AddedBy {
                    commit: commit.take().unwrap_or_default(),
                    subject: subject.to_owned(),
                },
                was_there_before,
                text: text.trim_end_matches('\r').to_owned(),
            });
            subject = "";
            was_there_before = false;
        } else if commit.is_none() {
            commit = line.split(' ').next().map(str::to_owned);
        } else if let Some(summary) = line.strip_prefix("summary ") {
            subject = summary;
        } else if line == "boundary" {
            was_there_before = true;
        }
    }
    lines
}

impl LeftOut {
    fn sort_in(
        &mut self,
        side: MergeSide,
        file: String,
        blamed: &[BlamedLine],
        missing: &HashSet<String>,
        before: &str,
    ) {
        let texts: Vec<&str> = blamed.iter().map(|line| line.text.as_str()).collect();
        let is_left_out: Vec<bool> = blamed
            .iter()
            .map(|line| {
                !line.was_there_before
                    && without_white_space(&line.text).is_some_and(|line| missing.contains(&line))
            })
            .collect();
        let left_out_in = |from: usize, to: usize| -> Vec<LineLeftOut> {
            (from..to)
                .filter(|at| is_left_out[*at])
                .map(|at| LineLeftOut {
                    line: at + 1,
                    text: blamed[at].text.clone(),
                    added_by: blamed[at].added_by.clone(),
                })
                .collect()
        };
        let mut others = Vec::new();
        let mut from = 0;
        for whole in functions::wholly_left_out(&texts, &is_left_out, before) {
            others.extend(left_out_in(from, whole.first));
            from = whole.last + 1;
            self.functions.push(FunctionLeftOut {
                file: file.clone(),
                side,
                name: whole.name,
                is_test: whole.is_test,
                first_line: whole.first + 1,
                last_line: whole.last + 1,
                lines: left_out_in(whole.first, from),
            });
        }
        others.extend(left_out_in(from, blamed.len()));
        if !others.is_empty() {
            self.lines.push(LinesLeftOut {
                file,
                side,
                lines: others,
            });
        }
    }
}

fn without_white_space(line: &str) -> Option<String> {
    let kept: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    (!kept.is_empty()).then_some(kept)
}

fn top_of(dir: &Path) -> Result<PathBuf, LeftOutUnread> {
    Ok(PathBuf::from(
        GIT.run(dir, &["rev-parse", "--show-toplevel"])?,
    ))
}

fn tree_as_it_stands(top: &Path) -> Result<String, LeftOutUnread> {
    let asks = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
    let index = PathBuf::from(GIT.run(top, &asks)?);
    let copy = |source| LeftOutUnread::Index {
        path: index.clone(),
        source,
    };
    let scratch = tempfile::tempdir().map_err(copy)?;
    let copied = scratch.path().join("index");
    std::fs::copy(&index, &copied).map_err(copy)?;
    let copied = copied.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", copied.as_str())];
    GIT.bytes_with(top, &["add", "-A"], &env, None)?;
    let tree = GIT.bytes_with(top, &["write-tree"], &env, None)?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}
