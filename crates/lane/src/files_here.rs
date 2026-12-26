use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::git::{Git, finder_file, stage_changes};
use crate::{DEFAULT_GIT_LIMIT, Error};

const SUBMODULES: char = '+';
const SUBMODULE_MODE: &str = "160000";
const SHARED_INDEX: &str = "sharedindex.";
const OWN_GIT_DIR: (&str, &str) = ("GIT_DIR", ".git");

pub(crate) fn git_tree_of(files: &str) -> &str {
    files.split_once(SUBMODULES).map_or(files, |(tree, _)| tree)
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Submodules {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) not_checked_out: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) edited: BTreeSet<String>,
}

pub(crate) fn submodules_of(files: &str) -> Submodules {
    files
        .split_once(SUBMODULES)
        .and_then(|(_, submodules)| serde_json::from_str(submodules).ok())
        .unwrap_or_default()
}

pub(crate) fn hold_submodules(files: &str) -> bool {
    files.contains(SUBMODULES)
}

pub(crate) fn a_commit_can_hold(files: &str) -> bool {
    submodules_of(files).edited.is_empty()
}

fn in_one_line(tree: &str, submodules: Option<&Submodules>) -> Result<String, Error> {
    let Some(submodules) = submodules else {
        return Ok(tree.to_owned());
    };
    let submodules = serde_json::to_string(submodules)?;
    Ok(format!("{tree}{SUBMODULES}{submodules}"))
}

pub(crate) fn commit_files_checked_out_as(commit_tree: &str, files: &str) -> Result<String, Error> {
    let as_here = hold_submodules(files).then(|| Submodules {
        edited: BTreeSet::new(),
        ..submodules_of(files)
    });
    in_one_line(commit_tree, as_here.as_ref())
}

pub(crate) fn with_submodules_of(files: &str, tree: &str) -> String {
    match files.split_once(SUBMODULES) {
        Some((_, submodules)) => format!("{tree}{SUBMODULES}{submodules}"),
        None => tree.to_owned(),
    }
}

pub(crate) fn start_of_any_checkout_of(commit_tree: &str) -> String {
    format!("{commit_tree}{SUBMODULES}")
}

pub(crate) fn files_as_they_stand(work_tree: &Path, run: &str) -> Result<String, Error> {
    Ok(files_here(work_tree, run)?.files)
}

pub(crate) struct FilesHere {
    pub(crate) files: String,
    pub(crate) tree_naming_commits: String,
}

pub(crate) fn files_here(work_tree: &Path, run: &str) -> Result<FilesHere, Error> {
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let mut submodules = None;
    let trees = Repository {
        git: &git,
        dir: work_tree,
        run,
        within: None,
    }
    .trees(&mut submodules)?;
    Ok(FilesHere {
        files: in_one_line(&trees.as_it_stands, submodules.as_ref())?,
        tree_naming_commits: trees.naming_commits,
    })
}

struct Trees {
    naming_commits: String,
    as_it_stands: String,
}

impl Trees {
    fn both(tree: String) -> Trees {
        Trees {
            naming_commits: tree.clone(),
            as_it_stands: tree,
        }
    }
}

struct Repository<'a> {
    git: &'a Git<'a>,
    dir: &'a Path,
    run: &'a str,
    within: Option<&'a Path>,
}

struct Submodule {
    commit: String,
    raw_path: Vec<u8>,
}

impl Repository<'_> {
    fn answer(
        &self,
        dir: &Path,
        args: &[&str],
        index: Option<&str>,
        input: Option<&[u8]>,
    ) -> Result<Vec<u8>, Error> {
        let mut env = Vec::new();
        env.extend(self.within.map(|_| OWN_GIT_DIR));
        env.extend(index.map(|index| ("GIT_INDEX_FILE", index)));
        Ok(self.git.bytes_with(dir, args, &env, input)?)
    }

    fn line(&self, args: &[&str], index: Option<&str>) -> Result<String, Error> {
        let answer = self.answer(self.dir, args, index, None)?;
        Ok(String::from_utf8_lossy(&answer).trim_end().to_owned())
    }

    fn trees(&self, submodules: &mut Option<Submodules>) -> Result<Trees, Error> {
        let answer = self.line(
            &[
                "rev-parse",
                "--show-object-format",
                "--path-format=absolute",
                "--git-path",
                "index",
            ],
            None,
        )?;
        let (format, real) = answer.split_once('\n').unwrap_or(("", &answer));
        let real = PathBuf::from(real);
        let scratch = real.with_file_name(format!(
            "wf-tree-{}-{}.index",
            self.run,
            uuid::Uuid::now_v7().simple()
        ));
        if real.exists() {
            copy_with_its_time(&real, &scratch).map_err(io("copy", &real))?;
        }
        let trees = self.trees_on(&scratch, format, submodules);
        match std::fs::remove_file(&scratch) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(io("remove", &scratch)(error)),
            _ => trees,
        }
    }

    fn trees_on(
        &self,
        scratch: &Path,
        format: &str,
        submodules: &mut Option<Submodules>,
    ) -> Result<Trees, Error> {
        let index = scratch.to_string_lossy().into_owned();
        let may_track_finder_files = match format {
            "sha1" => may_list(scratch, 20, tracked_finder_file)?,
            "sha256" => may_list(scratch, 32, tracked_finder_file)?,
            _ => true,
        };
        stage_changes(
            |args| self.answer(self.dir, args, Some(&index), None).map(drop),
            may_track_finder_files,
        )?;
        let tree = self.line(&["write-tree"], Some(&index))?;
        if !may_list_a_submodule(scratch, tree.len() / 2)? {
            return Ok(Trees::both(tree));
        }
        let top = match self.within {
            Some(_) => self.dir.to_path_buf(),
            None => PathBuf::from(self.line(&["rev-parse", "--show-toplevel"], None)?),
        };
        let listed = self.answer(&top, &["ls-files", "-s", "-z"], Some(&index), None)?;
        let mut changed = Vec::new();
        for submodule in submodules_in(&listed) {
            let held = submodules.get_or_insert_default();
            if let Some(files) = self.changed_files_of(&submodule, &top, held)? {
                changed.extend_from_slice(format!("{SUBMODULE_MODE} {files} 0\t").as_bytes());
                changed.extend_from_slice(&submodule.raw_path);
                changed.push(0);
            }
        }
        if changed.is_empty() {
            return Ok(Trees::both(tree));
        }
        let args = ["update-index", "-z", "--index-info"];
        self.answer(&top, &args, Some(&index), Some(&changed))?;
        Ok(Trees {
            naming_commits: tree,
            as_it_stands: self.line(&["write-tree"], Some(&index))?,
        })
    }

    fn changed_files_of(
        &self,
        submodule: &Submodule,
        top: &Path,
        submodules: &mut Submodules,
    ) -> Result<Option<String>, Error> {
        let path = Path::new(OsStr::from_bytes(&submodule.raw_path));
        let dir = top.join(path);
        let within = self.within.unwrap_or(Path::new("")).join(path);
        let shown = within.to_string_lossy().into_owned();
        if !is_checked_out(&dir)? {
            submodules.not_checked_out.insert(shown);
            return Ok(None);
        }
        let inside = Repository {
            git: self.git,
            dir: &dir,
            run: self.run,
            within: Some(&within),
        };
        let mut nested = None;
        let files = inside.trees(&mut nested)?.as_it_stands;
        let nested = nested.unwrap_or_default();
        submodules.not_checked_out.extend(nested.not_checked_out);
        submodules.edited.extend(nested.edited);
        let committed = format!("{}^{{tree}}", submodule.commit);
        let committed = inside.line(&["rev-parse", "--verify", &committed], None)?;
        if files == committed {
            return Ok(None);
        }
        submodules.edited.insert(shown);
        Ok(Some(files))
    }
}

fn io(what: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Error {
    move |source| Error::Io {
        what,
        path: path.to_path_buf(),
        source,
    }
}

fn copy_with_its_time(index: &Path, scratch: &Path) -> std::io::Result<()> {
    let written = index.metadata()?.modified()?;
    std::fs::copy(index, scratch)?;
    std::fs::File::options()
        .write(true)
        .open(scratch)?
        .set_modified(written)
}

fn is_checked_out(submodule: &Path) -> Result<bool, Error> {
    match submodule.join(".git").symlink_metadata() {
        Ok(_) => return Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(io("read", submodule)(error)),
    }
    let empty = |mut held: std::fs::ReadDir| {
        held.all(|entry| {
            entry.is_ok_and(|entry| {
                finder_file(entry.file_name().as_bytes())
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
            })
        })
    };
    match std::fs::read_dir(submodule).map(empty) {
        Ok(true) => Ok(false),
        Ok(false) => Err(io("read", submodule)(std::io::Error::other(
            "it holds files but is not checked out as the submodule it is, so git cannot say which of them count",
        ))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io("read", submodule)(error)),
    }
}

fn submodules_in(listed: &[u8]) -> Vec<Submodule> {
    listed
        .split(|byte| *byte == 0)
        .filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            let entry = std::str::from_utf8(&line[..tab]).ok()?;
            let mut fields = entry.split(' ');
            (fields.next() == Some(SUBMODULE_MODE)).then_some(())?;
            Some(Submodule {
                commit: fields.next()?.to_owned(),
                raw_path: line[tab + 1..].to_vec(),
            })
        })
        .collect()
}

pub(crate) fn may_list_a_submodule(index: &Path, object_id_bytes: usize) -> Result<bool, Error> {
    may_list(index, object_id_bytes, is_submodule)
}

fn is_submodule(mode: u32, _: Option<&[u8]>) -> bool {
    const KIND_OF_FILE: u32 = 0o170_000;
    const SUBMODULE: u32 = 0o160_000;
    mode & KIND_OF_FILE == SUBMODULE
}

fn tracked_finder_file(_: u32, path: Option<&[u8]>) -> bool {
    path.is_none_or(finder_file)
}

type MatchesEntry = fn(u32, Option<&[u8]>) -> bool;

fn may_list(index: &Path, object_id_bytes: usize, matches: MatchesEntry) -> Result<bool, Error> {
    let written = match std::fs::read(index) {
        Ok(written) => written,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io("read", index)(error)),
    };
    let beside = |name: &str| std::fs::read(index.with_file_name(name)).ok();
    Ok(lists(&written, object_id_bytes, &beside, matches) != Some(false))
}

fn lists(
    index: &[u8],
    object_id_bytes: usize,
    beside: &dyn Fn(&str) -> Option<Vec<u8>>,
    matches: MatchesEntry,
) -> Option<bool> {
    const HEADER: usize = 12;
    const MODE_AT: usize = 24;
    const OBJECT_ID_AT: usize = 40;
    const EXTENDED: u16 = 0x4000;
    const ENTRIES_ARE_IN_ANOTHER_FILE: &[u8] = b"link";

    let number = |at: usize| {
        let bytes = index.get(at..at + 4)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?))
    };
    if index.get(..4)? != b"DIRC" {
        return None;
    }
    let version = number(4)?;
    if !(2..=4).contains(&version) {
        return None;
    }
    let mut at = HEADER;
    for _ in 0..number(8)? {
        let mode = number(at + MODE_AT)?;
        let flags_at = at + OBJECT_ID_AT + object_id_bytes;
        let flags = u16::from_be_bytes(index.get(flags_at..flags_at + 2)?.try_into().ok()?);
        let mut path_at = flags_at + if flags & EXTENDED == 0 { 2 } else { 4 };
        if version == 4 {
            path_at += 1 + index
                .get(path_at..)?
                .iter()
                .position(|byte| byte & 0x80 == 0)?;
        }
        let path_end = path_at + index.get(path_at..)?.iter().position(|byte| *byte == 0)?;
        let path = (version != 4).then_some(&index[path_at..path_end]);
        if matches(mode, path) {
            return Some(true);
        }
        at = if version == 4 {
            path_end + 1
        } else {
            at + ((path_end - at) / 8 + 1) * 8
        };
    }
    let checksum_at = index.len().checked_sub(object_id_bytes)?;
    while at < checksum_at {
        if index.get(at..at + 4)? == ENTRIES_ARE_IN_ANOTHER_FILE {
            let shared = index.get(at + 8..at + 8 + object_id_bytes)?;
            if shared.iter().any(|byte| *byte != 0) {
                let id: String = shared.iter().map(|byte| format!("{byte:02x}")).collect();
                let shared = beside(&format!("{SHARED_INDEX}{id}"))?;
                if lists(&shared, object_id_bytes, &|_| None, matches)? {
                    return Some(true);
                }
            }
        }
        at += 8 + usize::try_from(number(at + 4)?).ok()?;
    }
    (at == checksum_at).then_some(false)
}

#[cfg(test)]
mod tests;
