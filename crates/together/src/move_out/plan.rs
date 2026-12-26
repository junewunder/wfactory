use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use machines::Machine;
use machines::move_out::State;
use sha2::{Digest, Sha256};
use wf::first_look::{ChangedBefore, WorkTree};

use super::git::{Entry, Git, listed, parts};
use super::there::There;
use super::{Move, MovedFile, Stays};
use crate::kept::Folder;
use crate::look::Looker;
use crate::note::{Changed, Content, Note, Notes, Session, Whose};
use crate::path_text::AnyPath;

const LETTERS_OF_THE_SESSION: usize = 8;
const NAMED: &str = "moved-out";
const MESSAGE: &str = "Changes of one session, moved out of a shared checkout";
const NEW_BLOB_FIELD: usize = 3;

pub struct Planned {
    pub tree: WorkTree,
    pub base: String,
    pub moves: Vec<MovedFile>,
    pub stays: Vec<Stays>,
}

pub type ChangedEarlier<'a> = dyn Fn(&[PathBuf]) -> anyhow::Result<Vec<ChangedBefore>> + 'a;

struct Asked<'a> {
    git: Git<'a>,
    base: &'a str,
}

struct Changes<'a> {
    of_the_session: Vec<&'a Changed>,
    of_others: Vec<(&'a Session, &'a Changed)>,
}

fn last_changes<'a>(note: &'a Note, top: &Path) -> Vec<&'a Changed> {
    let mut seen = HashSet::new();
    let newest_first = note.changed.iter().rev();
    newest_first
        .filter(|changed| changed.work_tree == top && seen.insert(changed.path.as_path()))
        .collect()
}

fn is_what_is_there(content: &Content, there: &There) -> bool {
    match (content, there) {
        (Content::Deleted, There::Nothing) => true,
        (Content::Sha256(known), There::File { sha256, .. }) => known == sha256,
        _ => false,
    }
}

impl Asked<'_> {
    fn is_committed(&self, changed: &Changed) -> anyhow::Result<bool> {
        let path = changed
            .path
            .to_str()
            .with_context(|| format!("{} is no text", changed.path.display()));
        let (Ok(path), false) = (path, changed.content == Content::NotRead) else {
            return Ok(false);
        };
        let since = format!("--since={}", changed.at.as_second() - 1);
        let answer = self.git.bytes(&[
            "log",
            "--format=",
            "--raw",
            "-z",
            "-m",
            "--no-abbrev",
            "--no-renames",
            "--full-history",
            &since,
            self.base,
            "--",
            path,
        ])?;
        let mut blobs: Vec<Option<String>> = parts(&answer)
            .filter(|part| part.starts_with(b":"))
            .filter_map(|part| part.split(|byte| *byte == b' ').nth(NEW_BLOB_FIELD))
            .map(|blob| String::from_utf8_lossy(blob).into_owned())
            .map(|blob| (!blob.bytes().all(|digit| digit == b'0')).then_some(blob))
            .collect();
        let at_base = self
            .git
            .entries_at(self.base, &HashSet::from([changed.path.as_path()]))?;
        blobs.push(at_base.get(&changed.path).map(|entry| entry.blob.clone()));
        for blob in blobs {
            let is_it = match (&changed.content, blob) {
                (Content::Deleted, None) => true,
                (Content::Sha256(known), Some(blob)) => {
                    let as_path = format!("--path={path}");
                    let text = self
                        .git
                        .bytes(&["cat-file", "--filters", &as_path, &blob])?;
                    *known == format!("{:x}", Sha256::digest(&text))
                }
                _ => false,
            };
            if is_it {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn blob_of(&self, path: &Path, there: &There) -> anyhow::Result<Option<String>> {
        let file = self.git_folder().join(path);
        let blob = match there {
            There::Nothing | There::Repository => return Ok(None),
            There::File { .. } if there.is_a_link() => {
                let to = std::fs::read_link(&file)
                    .with_context(|| format!("cannot read the link {}", file.display()))?;
                self.git
                    .told(&["hash-object", "--stdin"], to.as_os_str().as_bytes())?
            }
            There::File { .. } => {
                let mut list = path.as_os_str().as_bytes().to_vec();
                list.push(b'\n');
                self.git.told(&["hash-object", "--stdin-paths"], &list)?
            }
        };
        Ok(Some(String::from_utf8_lossy(&blob).trim().to_owned()))
    }

    fn git_folder(&self) -> &Path {
        self.git.folder()
    }

    fn why_staged_apart(
        &self,
        (path, there): (&Path, &There),
        staged: Option<&Entry>,
        committed: Option<&Entry>,
    ) -> anyhow::Result<Option<String>> {
        if [staged, committed]
            .into_iter()
            .flatten()
            .any(Entry::is_a_submodule)
            || *there == There::Repository
        {
            return Ok(Some(String::from("it is a repository of its own")));
        }
        let Some(staged) = staged else {
            return Ok(None);
        };
        if staged.is_in_conflict {
            return Ok(Some(String::from("a merge left it in conflict")));
        }
        let is_as_committed = committed.is_some_and(|entry| entry.blob == staged.blob);
        let only_said_to_be_new = committed.is_none() && staged.is_empty();
        if is_as_committed
            || only_said_to_be_new
            || self.blob_of(path, there)?.as_ref() == Some(&staged.blob)
        {
            return Ok(None);
        }
        Ok(Some(String::from(
            "what is staged of it is not what it holds",
        )))
    }
}

fn why_shared(
    asked: &Asked<'_>,
    changed: &Changed,
    there: &There,
    of_others: &[(&Session, &Changed)],
) -> anyhow::Result<Option<String>> {
    let mut others: Vec<&str> = Vec::new();
    for (session, other) in of_others {
        if other.path == changed.path
            && (is_what_is_there(&other.content, there) || !asked.is_committed(other)?)
        {
            others.push(&session.id);
        }
    }
    if !others.is_empty() {
        return Ok(Some(format!("{} changed it too", others.join(" and "))));
    }
    if let Whose::OneOf(sessions) = &changed.whose {
        let could: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        return Ok(Some(format!("{} changed it", could.join(" or "))));
    }
    if changed.content != Content::NotRead && !is_what_is_there(&changed.content, there) {
        return Ok(Some(String::from(
            "it was changed again, and by none of the session's calls",
        )));
    }
    Ok(None)
}

pub fn plan(
    folder: &Folder,
    state_dir: &Path,
    session: &Session,
    tree: WorkTree,
    changed_earlier: &ChangedEarlier<'_>,
) -> anyhow::Result<Planned> {
    let notes = {
        let locked = folder.lock()?;
        Looker::now(&locked, tree.clone())?;
        Notes::in_state(state_dir).all()?
    };
    let top = tree.folder().to_path_buf();
    let status = crate::git::status(&tree)?;
    let base = status.head.with_context(|| {
        format!(
            "{} has no commit yet, so no branch can start from it: commit once first",
            top.display()
        )
    })?;
    let uncommitted: HashSet<PathBuf> = status
        .uncommitted
        .into_iter()
        .map(|listed| listed.path)
        .collect();
    let mut changes = Changes {
        of_the_session: Vec::new(),
        of_others: Vec::new(),
    };
    for note in &notes {
        let here = last_changes(note, &top)
            .into_iter()
            .filter(|changed| uncommitted.contains(&changed.path));
        if note.session == *session {
            changes.of_the_session.extend(here);
        } else {
            changes
                .of_others
                .extend(here.map(|changed| (&note.session, changed)));
        }
    }
    changes
        .of_the_session
        .sort_by(|one, other| one.path.cmp(&other.path));
    let asked = Asked {
        git: Git::in_folder(&top),
        base: &base,
    };
    let mut its = Vec::new();
    for changed in changes.of_the_session {
        let there = There::at(&top, &changed.path)?;
        let is_its = changed.content == Content::NotRead
            || is_what_is_there(&changed.content, &there)
            || !asked.is_committed(changed)?;
        if is_its {
            its.push((changed, there));
        }
    }
    let wanted: HashSet<&Path> = its
        .iter()
        .map(|(changed, _)| changed.path.as_path())
        .collect();
    let staged = asked.git.entries_in_the_index(&wanted)?;
    let committed = asked.git.entries_at(&base, &wanted)?;
    let files: Vec<PathBuf> = its.iter().map(|(changed, _)| changed.file()).collect();
    let earlier = changed_earlier(&files)?;
    let mut moves = Vec::new();
    let mut stays = Vec::new();
    for ((changed, there), earlier) in its.into_iter().zip(earlier) {
        let path = &changed.path;
        let in_git = (staged.get(path), committed.get(path));
        let why = match why_shared(&asked, changed, &there, &changes.of_others)? {
            Some(why) => Some(why),
            None if matches!(
                earlier,
                ChangedBefore::AndSince | ChangedBefore::AndUntouchedSince
            ) =>
            {
                Some(String::from(
                    "it was already changed when the session began",
                ))
            }
            None => asked.why_staged_apart((path, &there), in_git.0, in_git.1)?,
        };
        let path = AnyPath(path.clone());
        match why {
            Some(why) => stays.push(Stays { path, why }),
            None => moves.push(MovedFile { path, was: there }),
        }
    }
    Ok(Planned {
        tree,
        base,
        moves,
        stays,
    })
}

impl Planned {
    pub fn commit(self, session: &Session) -> anyhow::Result<Move> {
        let top = self.tree.folder();
        let made = tempfile::tempdir().context("cannot make a folder for an index")?;
        let index = made.path().join("index");
        let git = Git::in_folder(top);
        let apart = git.with_index(&index);
        apart.bytes(&["read-tree", &self.base])?;
        let paths = listed(self.moves.iter().map(|file| file.path.0.as_path()));
        apart.told(
            &[
                "update-index",
                "--add",
                "--remove",
                "--replace",
                "-z",
                "--stdin",
            ],
            &paths,
        )?;
        let files = apart.text(&["write-tree"])?;
        let commit = git.text(&["commit-tree", &files, "-p", &self.base, "-m", MESSAGE])?;
        let (branch, folder) = free_names(&git, top, session)?;
        Ok(Move {
            session: session.clone(),
            checkout: top.to_path_buf(),
            folder,
            branch,
            base: self.base,
            commit,
            files: self.moves,
            stays: self.stays,
            state: State::INITIAL,
            told_subagents: Vec::new(),
        })
    }
}

fn free_names(git: &Git<'_>, top: &Path, session: &Session) -> anyhow::Result<(String, PathBuf)> {
    let (Some(beside), Some(name)) = (top.parent(), top.file_name()) else {
        bail!(
            "there is no folder beside {} for a work tree",
            top.display()
        );
    };
    let of_the_session: String = session
        .id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(LETTERS_OF_THE_SESSION)
        .collect();
    let branch = format!("{NAMED}-{}", of_the_session.to_ascii_lowercase());
    for nth in 1.. {
        let branch = match nth {
            1 => branch.clone(),
            nth => format!("{branch}-{nth}"),
        };
        let mut folder = name.to_os_string();
        folder.push(format!("-{branch}"));
        let folder = beside.join(folder);
        let is_free = folder.symlink_metadata().is_err()
            && git.commit_at(&format!("refs/heads/{branch}"))?.is_none();
        if is_free {
            return Ok((branch, folder));
        }
    }
    bail!("no name is free for the branch")
}
