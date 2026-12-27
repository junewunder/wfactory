use std::collections::{BTreeSet, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use machines::Machine;
use machines::move_out::State;
use sha2::{Digest, Sha256};
use wf::Hand;
use wf::first_look::{
    ChangedBefore, WorkTree, changed_before_each, was_changed_when_the_session_began,
};
use wf::hook::App;

use super::git::{Entries, Entry, Git, listed, parts};
use super::there::{There, as_git_writes};
use super::{Move, MovedFile, Stays};
use crate::kept::Folder;
use crate::look::{AtStart, Looker, STARTS};
use crate::note::{Changed, Content, Note, Notes, Session, Whose};
use crate::path_text::AnyPath;

const LETTERS_OF_THE_SESSION: usize = 8;
const NAMED: &str = "moved-out";
const MESSAGE: &str = "Changes of one session, moved out of a shared checkout";
const NEW_MODE_FIELD: usize = 1;
const NEW_BLOB_FIELD: usize = 3;

pub struct Planned {
    pub tree: WorkTree,
    pub base: String,
    pub moves: Vec<MovedFile>,
    pub stays: Vec<Stays>,
}

struct Asked<'a> {
    git: Git<'a>,
    base: &'a str,
    heeds_modes: bool,
}

struct Committed {
    mode: String,
    blob: String,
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

fn is_what_is_there(changed: &Changed, there: &There) -> bool {
    match (&changed.content, there) {
        (Content::Deleted, There::Nothing) => true,
        (Content::Sha256(known), There::File { sha256, mode }) => {
            known == sha256 && changed.mode.is_none_or(|known| known == *mode)
        }
        _ => false,
    }
}

fn committed_by(raw: &[u8]) -> Option<Option<Committed>> {
    let field = |nth| {
        let field = raw.split(|byte| *byte == b' ').nth(nth)?;
        Some(String::from_utf8_lossy(field).into_owned())
    };
    let (mode, blob) = (field(NEW_MODE_FIELD)?, field(NEW_BLOB_FIELD)?);
    let is_there = blob.bytes().any(|digit| digit != b'0');
    Some(is_there.then_some(Committed { mode, blob }))
}

impl Asked<'_> {
    fn is_committed(&self, changed: &Changed, there: &There) -> anyhow::Result<bool> {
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
            "--no-show-signature",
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
        let mut committed: Vec<Option<Committed>> = parts(&answer)
            .filter(|part| part.starts_with(b":"))
            .filter_map(committed_by)
            .collect();
        let at_base = self
            .git
            .entries_at(self.base, &HashSet::from([changed.path.as_path()]))?;
        let at_base = at_base.get(&changed.path).map(|entry| Committed {
            mode: entry.mode.clone(),
            blob: entry.blob.clone(),
        });
        let has_the_mode_of_the_base = match (there, &at_base) {
            (There::File { mode, .. }, Some(at_base)) => as_git_writes(*mode) == at_base.mode,
            _ => false,
        };
        let any_mode_will_do = !self.heeds_modes || has_the_mode_of_the_base;
        committed.push(at_base);
        for committed in committed {
            let is_it = match (&changed.content, committed) {
                (Content::Deleted, None) => true,
                (Content::Sha256(known), Some(Committed { mode, blob }))
                    if any_mode_will_do
                        || changed
                            .mode
                            .is_some_and(|known| as_git_writes(known) == mode) =>
                {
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
            && (is_what_is_there(other, there) || !asked.is_committed(other, there)?)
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
    if changed.content != Content::NotRead && !is_what_is_there(changed, there) {
        return Ok(Some(String::from(
            "it was changed again, and by none of the session's calls",
        )));
    }
    Ok(None)
}

fn new_in_a_folder(files: &BTreeSet<&Path>, path: &Path) -> bool {
    let Some(root) = path.iter().next().map(Path::new) else {
        return false;
    };
    let holds = |place: &Path| {
        files
            .range(place..)
            .next()
            .is_some_and(|file| file.starts_with(place))
    };
    holds(root) && !holds(path) && !path.ancestors().any(|place| files.contains(place))
}

fn changed_earlier(
    hand: &Hand<'_, ()>,
    app: App,
    session: &Session,
    tree: &WorkTree,
    its: &[(&Changed, There)],
    committed: &Entries,
    start: Option<&AtStart>,
) -> anyhow::Result<Vec<ChangedBefore>> {
    let files: Vec<PathBuf> = its.iter().map(|(changed, _)| changed.file()).collect();
    let mut earlier = changed_before_each(hand, app, &session.id, &files)?;
    if !earlier.contains(&ChangedBefore::NotKnown) {
        return Ok(earlier);
    }
    let Some(paths) = start.and_then(|start| start.files_in(tree)) else {
        return Ok(earlier);
    };
    let listed = was_changed_when_the_session_began(hand, app, &session.id, &files)?;
    for (((changed, there), before), listed) in its.iter().zip(&mut earlier).zip(listed) {
        if *before == ChangedBefore::NotKnown
            && listed
            && matches!(there, There::File { .. })
            && !committed.contains_key(&changed.path)
            && new_in_a_folder(&paths, &changed.path)
        {
            *before = ChangedBefore::No;
        }
    }
    Ok(earlier)
}

pub fn plan(
    folder: &Folder,
    hand: &Hand<'_, ()>,
    session: &Session,
    tree: WorkTree,
    app: App,
) -> anyhow::Result<Planned> {
    let (notes, start) = {
        let locked = folder.lock()?;
        Looker::now(&locked, tree.clone())?;
        let notes = Notes::in_state(hand.state_dir()).all()?;
        let start = locked.read::<AtStart>(&session.file_in(STARTS))?;
        (notes, start)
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
    let git = Git::in_folder(&top);
    let asked = Asked {
        heeds_modes: git.heeds_modes()?,
        git,
        base: &base,
    };
    let mut its = Vec::new();
    for changed in changes.of_the_session {
        let there = There::at(&top, &changed.path)?;
        let is_its = changed.content == Content::NotRead
            || is_what_is_there(changed, &there)
            || !asked.is_committed(changed, &there)?;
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
    let earlier = changed_earlier(hand, app, session, &tree, &its, &committed, start.as_ref())?;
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
            None => asked
                .why_staged_apart((path, &there), in_git.0, in_git.1)?
                .or_else(|| {
                    (earlier == ChangedBefore::NotKnown).then(|| {
                        String::from(
                            "it is not known whether it was already changed when the session began",
                        )
                    })
                }),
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
